//! Request-level guards that run before any log, credit or KumoMTA work.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`outbound`] | `lib/outbound-guard.ts` |
//! | [`duplicate`] | `lib/duplicate-guard.ts` |
//! | [`rate_limit`] | `middleware/rate-limiter.ts` |
//! | [`from_address`] | `steps/step-1-parse-from.ts`, `steps/step-1b-check-key-scope.ts` |
//! | [`domain`] | `steps/step-2-verify-domain.ts` |
//! | [`suppressions`] | `steps/step-2b-check-suppressions.ts` |
//!
//! Tests ported: `outbound-guard.test.ts`, `non-latin-subject-orgs.test.ts`,
//! `sender-spoofing.test.ts` (the guard half; the `buildRfcMessage` half is
//! in `compose::mime`), `duplicate-guard.test.ts`, `rate-limiter-batch-cost.test.ts`,
//! `rate-limiter-daily-cap.test.ts`, `suppression-case.test.ts`,
//! `delegated-api-key.test.ts` (the step 1b half; the header resolution is
//! in `auth.rs`).

use std::sync::LazyLock;

use regex::Regex;

use crate::js::js_trim;

mod db;
pub mod domain;
pub mod duplicate;
pub mod from_address;
pub mod outbound;
pub mod rate_limit;
pub mod suppressions;

static ANGLED_EMAIL: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"<([^<>]+@[^<>]+)>").expect("valid regex"));
static PLAIN_EMAIL: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}").expect("valid regex")
});

/// `bareEmail` (duplicate guard) / `normalizeBareEmail` (step 2b), which are
/// the same function in TS: `"Name <email>"` → `"email"`, else the first
/// address-looking run, else the input; JS-trimmed and lowercased.
pub(crate) fn bare_email(raw: &str) -> String {
	if let Some(angled) = ANGLED_EMAIL.captures(raw).and_then(|c| c.get(1)) {
		return js_trim(angled.as_str()).to_lowercase();
	}
	let plain = PLAIN_EMAIL.find(raw).map_or(raw, |m| m.as_str());
	js_trim(plain).to_lowercase()
}

/// `toArray(value)` / the `!value` guard of `toList`: `undefined` and `""`
/// (falsy) give `[]`, a string gives `[value]`, an array is itself.
pub(crate) fn js_to_array(value: Option<&crate::models::OneOrMany>) -> &[String] {
	match value {
		None => &[],
		Some(crate::models::OneOrMany::One(s)) if s.is_empty() => &[],
		Some(v) => v.as_slice(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn bare_email_matches_ts() {
		assert_eq!(bare_email("News <NEWS@acme.com>"), "news@acme.com");
		assert_eq!(bare_email("  Victim@Example.com "), "victim@example.com");
		assert_eq!(bare_email("junk x@y.io junk"), "x@y.io");
		assert_eq!(bare_email(" not-an-email "), "not-an-email");
		assert_eq!(bare_email("\u{feff}a@b.co"), "a@b.co");
	}
}
