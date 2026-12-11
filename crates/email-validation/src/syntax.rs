//! RFC 5322 / 5321 shape checks (`syntax.ts`). Hand-written scanners, no
//! regexes, so every check is linear in the input.

use crate::types::SyntaxFailure;

const MAX_LOCAL_PART: usize = 64;
/// 253, not 255: RFC 5321 counts the length octets the wire format adds.
const MAX_DOMAIN: usize = 253;
const MAX_LABEL: usize = 63;

fn is_atom_char(c: char) -> bool {
	c.is_ascii_lowercase() || c.is_ascii_digit() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// `^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$`
fn is_domain_label(label: &str) -> bool {
	let bytes = label.as_bytes();
	let alnum = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
	!bytes.is_empty()
		&& alnum(&bytes[0])
		&& alnum(&bytes[bytes.len() - 1])
		&& bytes.iter().all(|b| alnum(b) || *b == b'-')
}

/// `^(?:[a-z]{2,}|xn--[a-z0-9-]{2,})$`
fn is_tld(tld: &str) -> bool {
	if let Some(rest) = tld.strip_prefix("xn--")
		&& rest.len() >= 2
		&& rest
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
	{
		return true;
	}
	tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_lowercase())
}

pub fn validate_local_part(local_part: &str) -> Option<SyntaxFailure> {
	if local_part.is_empty() {
		return Some(SyntaxFailure::LocalPartEmpty);
	}
	// JS `.length` counts UTF-16 units; anything non-ASCII fails the atom
	// check below anyway, so byte length gives the same verdicts.
	if local_part.chars().count() > MAX_LOCAL_PART {
		return Some(SyntaxFailure::LocalPartTooLong);
	}
	if local_part.starts_with('.') || local_part.ends_with('.') || local_part.contains("..") {
		return Some(SyntaxFailure::LocalPartInvalid);
	}
	if !local_part
		.split('.')
		.all(|atom| atom.chars().all(is_atom_char))
	{
		return Some(SyntaxFailure::LocalPartInvalid);
	}
	None
}

pub fn validate_domain(domain: &str) -> Option<SyntaxFailure> {
	if domain.len() > MAX_DOMAIN {
		return Some(SyntaxFailure::DomainTooLong);
	}
	let labels: Vec<&str> = domain.split('.').collect();
	if labels.len() < 2 {
		return Some(SyntaxFailure::DomainSingleLabel);
	}
	for label in &labels {
		if label.is_empty() {
			return Some(SyntaxFailure::DomainLabelEmpty);
		}
		if label.len() > MAX_LABEL {
			return Some(SyntaxFailure::DomainLabelTooLong);
		}
		if label.starts_with('-') || label.ends_with('-') {
			return Some(SyntaxFailure::DomainLabelHyphen);
		}
		if !is_domain_label(label) {
			return Some(SyntaxFailure::DomainInvalid);
		}
	}
	if !is_tld(labels[labels.len() - 1]) {
		return Some(SyntaxFailure::TldInvalid);
	}
	None
}
