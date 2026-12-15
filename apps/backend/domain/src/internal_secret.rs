//! A port of `src/lib/internal-secret.ts`: the `x-internal-secret` header
//! our own infrastructure (KumoMTA, Dovecot, services) sends.
//!
//! The configured secret is `Config::configured_internal_secret`: known
//! insecure defaults are dropped outside development, so a misconfigured
//! deploy rejects every internal call instead of trusting a public value.

use axum::http::HeaderMap;
use reloop_service::{ApiError, auth::timing_safe_eq};

use crate::errors;

/// `INTERNAL_SECRET_HEADER`.
pub const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";

/// The header's value, when present and valid UTF-8 (`headers.get(..)`).
pub fn header(headers: &HeaderMap) -> Option<&str> {
	headers
		.get(INTERNAL_SECRET_HEADER)
		.and_then(|value| value.to_str().ok())
}

/// `isInternalSecret`: constant-time, so the comparison does not leak how
/// much of a guess was right.
pub fn is_internal_secret(header: Option<&str>, secret: Option<&str>) -> bool {
	match (header, secret) {
		(Some(header), Some(secret)) if !header.is_empty() && !secret.is_empty() => {
			timing_safe_eq(header, secret)
		}
		_ => false,
	}
}

/// `assertInternalSecret`: 401 unless the caller holds the internal secret.
/// Routes that hand out secrets (DKIM private keys, relay passwords) or
/// answer questions only the MTA should ask use this: an org API key, OAuth
/// token or session is never enough on its own.
pub fn assert_internal_secret(header: Option<&str>, secret: Option<&str>) -> Result<(), ApiError> {
	if is_internal_secret(header, secret) {
		Ok(())
	} else {
		Err(errors::auth::internal_secret_required())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn compares_exactly() {
		assert!(is_internal_secret(Some("s3cret"), Some("s3cret")));
		assert!(!is_internal_secret(Some("s3cre"), Some("s3cret")));
		assert!(!is_internal_secret(None, Some("s3cret")));
		assert!(!is_internal_secret(Some(""), Some("")));
		assert!(!is_internal_secret(Some("s3cret"), None));
		let error = assert_internal_secret(None, Some("x")).unwrap_err();
		assert_eq!(error.status, 401);
		assert_eq!(error.body.message, "Unauthorized");
		assert_eq!(error.body.why.as_deref(), Some("Internal secret required"));
	}
}
