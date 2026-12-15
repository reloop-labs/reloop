//! Validation of the public application form (`createBody`) and the review
//! body (`updateBody`), with TypeBox's limits.
//!
//! TS checked lengths before trimming, so a whitespace-only name or company
//! passed and was stored empty. Here the maximums apply to the value as
//! sent (TypeBox's rule) and the minimums to the trimmed value. Lengths are
//! UTF-16 code units, like a JS string's `length`.
//!
//! The email is trimmed and lowercased before its format check, so
//! `" a@b.co "` is accepted and stored as `a@b.co` where TS answered 422.
//! Deliberate: the address is stored normalized, which the pending-email
//! check relies on.

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};

use super::models::{CreateBody, NewApplication};
use crate::extract::js_len;

/// Elysia's `format: "email"` pattern.
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)^[a-z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$",
	)
	.expect("valid regex")
});

/// Longest `reviewNote`.
pub const MAX_REVIEW_NOTE: usize = 5000;

struct Checker(Vec<ApiFieldError>);

impl Checker {
	fn fail(&mut self, path: &str, message: String) {
		self.0.push(ApiFieldError {
			path: path.into(),
			message,
		});
	}

	/// Required text: at most `max` as sent, at least `min` once trimmed.
	fn required(&mut self, path: &str, value: &str, min: usize, max: usize) -> String {
		let trimmed = value.trim();
		if js_len(value) > max {
			self.fail(path, format!("must be at most {max} characters"));
		} else if js_len(trimmed) < min {
			self.fail(path, format!("must be at least {min} characters"));
		}
		trimmed.to_string()
	}

	/// Optional text: at most `max`; blank reads as absent.
	fn optional(&mut self, path: &str, value: &Option<String>, max: usize) -> Option<String> {
		let value = value.as_deref()?;
		if js_len(value) > max {
			self.fail(path, format!("must be at most {max} characters"));
		}
		Some(value.trim().to_string()).filter(|v| !v.is_empty())
	}
}

/// The form as a row to insert (email lowercased, text trimmed), or 422.
pub fn new_application(body: &CreateBody) -> Result<NewApplication, ApiError> {
	let mut check = Checker(Vec::new());
	let email = check.required("/email", &body.email, 3, 255).to_lowercase();
	if check.0.is_empty() && !EMAIL.is_match(&email) {
		check.fail("/email", "must be an email address".into());
	}
	let app = NewApplication {
		email,
		full_name: check.required("/fullName", &body.full_name, 1, 120),
		company: check.required("/company", &body.company, 1, 160),
		website: check.optional("/website", &body.website, 255),
		role: check.optional("/role", &body.role, 120),
		monthly_volume: check.optional("/monthlyVolume", &body.monthly_volume, 60),
		use_case: check.required("/useCase", &body.use_case, 10, 5000),
	};
	if check.0.is_empty() {
		Ok(app)
	} else {
		Err(ApiError::validation("request body", check.0))
	}
}

/// The review note to store: trimmed, `None` when blank, 422 when too long.
pub fn review_note(note: Option<&str>) -> Result<Option<String>, ApiError> {
	let mut check = Checker(Vec::new());
	let note = check.optional("/reviewNote", &note.map(str::to_string), MAX_REVIEW_NOTE);
	if check.0.is_empty() {
		Ok(note)
	} else {
		Err(ApiError::validation("request body", check.0))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn body() -> CreateBody {
		CreateBody {
			email: "  Founder@Example.COM ".into(),
			full_name: " Ada ".into(),
			company: "Acme".into(),
			website: Some("   ".into()),
			role: Some(" CTO ".into()),
			monthly_volume: None,
			use_case: "Transactional email for our app".into(),
		}
	}

	fn paths(error: ApiError) -> Vec<String> {
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn normalizes_a_valid_form() {
		let app = new_application(&body()).unwrap();
		assert_eq!(app.email, "founder@example.com");
		assert_eq!(app.full_name, "Ada");
		assert_eq!(app.website, None);
		assert_eq!(app.role.as_deref(), Some("CTO"));
		assert_eq!(app.monthly_volume, None);
	}

	#[test]
	fn emails_are_checked_after_trimming() {
		// More lenient than TS, which ran `format: "email"` on the raw value.
		let mut padded = body();
		padded.email = " founder@acme.com ".into();
		assert_eq!(new_application(&padded).unwrap().email, "founder@acme.com");
		padded.email = " not an email ".into();
		assert_eq!(paths(new_application(&padded).unwrap_err()), ["/email"]);
	}

	#[test]
	fn rejects_bad_fields_with_pointers() {
		let mut bad = body();
		bad.email = "not-an-email".into();
		bad.full_name = "   ".into();
		bad.use_case = "too short".into();
		bad.monthly_volume = Some("x".repeat(61));
		let error = new_application(&bad).unwrap_err();
		assert_eq!(error.status, 422);
		assert_eq!(
			paths(error),
			["/email", "/fullName", "/monthlyVolume", "/useCase"]
		);

		let mut long = body();
		long.company = "c".repeat(161);
		assert_eq!(paths(new_application(&long).unwrap_err()), ["/company"]);
	}

	#[test]
	fn review_notes() {
		assert_eq!(review_note(None).unwrap(), None);
		assert_eq!(review_note(Some("  ")).unwrap(), None);
		assert_eq!(review_note(Some(" ok ")).unwrap().as_deref(), Some("ok"));
		let long = "n".repeat(MAX_REVIEW_NOTE + 1);
		assert_eq!(review_note(Some(&long)).unwrap_err().status, 422);
	}
}
