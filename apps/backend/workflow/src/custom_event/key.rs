//! Custom event keys (`lib/custom-event/key.ts`): machine-safe keys such as
//! `trigger.signed_up`, always under the `trigger.` prefix.

use crate::js;

pub const TRIGGER_PREFIX: &str = "trigger.";
pub const MAX_KEY_LENGTH: usize = 128;

/// `^[a-z][a-z0-9_.-]{0,127}$`.
pub fn is_valid_event_key(key: &str) -> bool {
	let bytes = key.as_bytes();
	(1..=MAX_KEY_LENGTH).contains(&bytes.len())
		&& bytes[0].is_ascii_lowercase()
		&& bytes[1..].iter().all(|b| {
			b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
		})
}

/// `raw.trim().toLowerCase()`.
pub fn normalize_event_key(raw: &str) -> String {
	js::js_trim(raw).to_lowercase()
}

/// The key with the `trigger.` prefix, at most 128 characters.
pub fn ensure_trigger_prefix(key: &str) -> String {
	let normalized = normalize_event_key(key);
	if normalized.starts_with(TRIGGER_PREFIX) {
		return js::slice(&normalized, MAX_KEY_LENGTH).to_string();
	}
	// Leading dots / underscores / hyphens go before prefixing.
	let suffix = normalized.trim_start_matches(['.', '_', '-']);
	if suffix.is_empty() {
		return format!("{TRIGGER_PREFIX}event");
	}
	js::slice(&format!("{TRIGGER_PREFIX}{suffix}"), MAX_KEY_LENGTH).to_string()
}

/// A key made from an event's display name (`User signed up` →
/// `trigger.user.signed.up`).
pub fn slugify_event_key_from_name(name: &str) -> String {
	let lower = js::js_trim(name).to_lowercase();
	let mut base = String::with_capacity(lower.len());
	let mut in_gap = false;
	for c in lower.chars() {
		if c.is_ascii_lowercase() || c.is_ascii_digit() {
			base.push(c);
			in_gap = false;
		} else if !in_gap {
			base.push('.');
			in_gap = true;
		}
	}
	let base = js::slice(base.trim_matches('.'), MAX_KEY_LENGTH);
	let slug = if base.is_empty() { "event" } else { base };
	if slug.starts_with(TRIGGER_PREFIX) {
		return js::slice(slug, MAX_KEY_LENGTH).to_string();
	}
	let cleaned = slug.trim_start_matches('.');
	js::slice(&format!("{TRIGGER_PREFIX}{cleaned}"), MAX_KEY_LENGTH).to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn prefixes_and_normalizes_keys() {
		assert_eq!(
			ensure_trigger_prefix(" User.Signed_Up "),
			"trigger.user.signed_up"
		);
		assert_eq!(ensure_trigger_prefix("trigger.x"), "trigger.x");
		assert_eq!(ensure_trigger_prefix("._-x"), "trigger.x");
		assert_eq!(ensure_trigger_prefix("..."), "trigger.event");
		assert_eq!(ensure_trigger_prefix(&"a".repeat(200)).len(), 128);
	}

	#[test]
	fn slugifies_names() {
		assert_eq!(
			slugify_event_key_from_name("User signed up"),
			"trigger.user.signed.up"
		);
		assert_eq!(slugify_event_key_from_name("  !!  "), "trigger.event");
		assert_eq!(slugify_event_key_from_name("Trigger: Paid"), "trigger.paid");
		assert_eq!(slugify_event_key_from_name("Café ü"), "trigger.caf");
	}

	#[test]
	fn validates_keys() {
		assert!(is_valid_event_key("trigger.signed_up"));
		assert!(!is_valid_event_key("trigger.User Signed Up"));
		assert!(!is_valid_event_key(""));
		assert!(!is_valid_event_key("1abc"));
		assert!(!is_valid_event_key(&format!("t{}", "a".repeat(128))));
	}
}
