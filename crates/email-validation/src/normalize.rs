//! Input cleanup and splitting (`normalize.ts`).

use crate::types::{InputKind, SyntaxFailure};

/// A successfully split input. `domain` is lowercase ASCII (IDNs converted
/// to punycode); `unicode_domain` is the form the caller typed, when it
/// differed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedInput {
	pub kind: InputKind,
	pub normalized_input: String,
	pub local_part: Option<String>,
	pub domain: String,
	pub unicode_domain: Option<String>,
}

/// Trims, unwraps `mailto:` and `<...>`, lowercases.
fn clean(raw: &str) -> String {
	let mut value = raw.trim();
	// Byte comparison: slicing `value[..7]` would panic inside a multi-byte
	// character (`user@münchen.de`).
	if value
		.as_bytes()
		.get(..7)
		.is_some_and(|head| head.eq_ignore_ascii_case(b"mailto:"))
	{
		value = value[7..].trim();
	}
	if value.len() >= 2 && value.starts_with('<') && value.ends_with('>') {
		value = value[1..value.len() - 1].trim();
	}
	value.to_lowercase()
}

/// `parseInput`. On failure returns the normalized input and the reason.
pub fn parse_input(raw: &str) -> Result<ParsedInput, (String, SyntaxFailure)> {
	let normalized = clean(raw);
	if normalized.is_empty() {
		return Err((normalized, SyntaxFailure::Empty));
	}

	let at = normalized.rfind('@');
	let (local_part, raw_domain) = match at {
		Some(i) => (Some(&normalized[..i]), &normalized[i + 1..]),
		None => (None, normalized.as_str()),
	};

	if let Some(local) = local_part {
		if local.is_empty() {
			return Err((normalized, SyntaxFailure::LocalPartEmpty));
		}
		if local.contains('@') {
			return Err((normalized, SyntaxFailure::MultipleAt));
		}
		if raw_domain.is_empty() {
			return Err((normalized, SyntaxFailure::NoDomain));
		}
	}

	let without_root_dot = raw_domain.strip_suffix('.').unwrap_or(raw_domain);
	if without_root_dot.is_empty() {
		return Err((normalized, SyntaxFailure::DomainInvalid));
	}

	// Printable ASCII needs no IDNA conversion (as in the TS package).
	let printable_ascii = without_root_dot.bytes().all(|b| (0x21..=0x7e).contains(&b));
	let ascii = if printable_ascii {
		without_root_dot.to_string()
	} else {
		match idna::domain_to_ascii(without_root_dot) {
			Ok(ascii) if !ascii.is_empty() => ascii,
			_ => return Err((normalized, SyntaxFailure::DomainInvalid)),
		}
	};

	let unicode_domain = (without_root_dot != ascii).then(|| without_root_dot.to_string());
	let local_part = local_part.map(str::to_string);
	Ok(ParsedInput {
		kind: if local_part.is_some() {
			InputKind::Email
		} else {
			InputKind::Domain
		},
		normalized_input: normalized,
		local_part,
		domain: ascii,
		unicode_domain,
	})
}

/// `support+billing` → `support`.
pub fn strip_plus_tag(local_part: &str) -> &str {
	local_part
		.split_once('+')
		.map_or(local_part, |(head, _)| head)
}
