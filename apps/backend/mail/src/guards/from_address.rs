//! Steps 1 and 1b: the From domain (`parseFromAddress_step1`) and the
//! restricted API key's address scope (`checkApiKeyScope_step1b`, over
//! `reloop_service::scope::{load, SenderScope::allows_address}`).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{
	ApiError,
	scope::{self, SenderScope, js_trim},
};
use sqlx::PgPool;

use crate::errors::{self, SendResult};

static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^>]+)>").expect("valid regex"));

/// `parseFromAddress_step1`: the domain of `from` (400 `invalidFromAddress`).
/// Handles RFC 5322 `"Display Name <email@domain>"` or plain
/// `"email@domain"`. As in TS, the domain is the text between the first
/// and second `@`.
pub fn parse_from_address_step1(from: &str) -> Result<String, ApiError> {
	let email_address = ANGLE
		.captures(from)
		.and_then(|c| c.get(1))
		.map_or(from, |m| m.as_str());

	let mut from_parts = email_address.split('@');
	from_parts.next();
	let Some(domain_name) = from_parts.next() else {
		return Err(errors::invalid_from_address(from));
	};
	if domain_name.is_empty() {
		return Err(errors::invalid_from_address(from));
	}
	Ok(domain_name.to_string())
}

/// `bareFromAddress`: `"Name <a@b.com>"` → `a@b.com`, trimmed, lowercased.
pub fn bare_from_address(from: &str) -> String {
	let angle = ANGLE
		.captures(from)
		.and_then(|c| c.get(1))
		.map_or(from, |m| m.as_str());
	js_trim(angle).to_lowercase()
}

/// The scope check itself, on an already loaded scope (the TS `loadScope`
/// test seam).
pub fn check_scope_allows_from(scope: &SenderScope, from: &str) -> Result<(), ApiError> {
	let address = bare_from_address(from);
	if !scope.allows_address(&address) {
		return Err(errors::api_key_address_not_allowed(&address));
	}
	Ok(())
}

/// `checkApiKeyScope_step1b`: keys with address restrictions
/// (`api_key_scope`) may only send from the domains or addresses they list.
/// Unrestricted keys pass. Applies to the caller's own key and to the key
/// an internal service sends for (`x-reloop-api-key-id`).
pub async fn check_api_key_scope_step1b(
	db: &PgPool,
	api_key_id: &str,
	from: &str,
) -> SendResult<()> {
	let scope = scope::load(db, api_key_id).await?;
	check_scope_allows_from(&scope, from)?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use reloop_service::scope::ScopeEntry;

	use super::*;
	use crate::auth::scoped_api_key_id;

	#[test]
	fn parses_the_from_domain_like_ts() {
		assert_eq!(parse_from_address_step1("a@b.com").unwrap(), "b.com");
		assert_eq!(
			parse_from_address_step1("Acme <hello@news.acme.com>").unwrap(),
			"news.acme.com"
		);
		// `split("@")[1]`: the second segment, not the last.
		assert_eq!(parse_from_address_step1("a@b@c.com").unwrap(), "b");
		for from in ["nobody", "a@", "Name <nobody>"] {
			let err = parse_from_address_step1(from).unwrap_err();
			assert_eq!(err.status.as_u16(), 400);
			assert_eq!(err.body.message, "Invalid sender address");
			assert_eq!(
				err.body.why,
				Some(format!("The address '{from}' is not a valid email format"))
			);
		}
	}

	#[test]
	fn bare_from_address_trims_and_lowercases() {
		assert_eq!(
			bare_from_address("Acme < Hello@News.Acme.com >"),
			"hello@news.acme.com"
		);
		assert_eq!(bare_from_address(" Me@Mine.com "), "me@mine.com");
	}

	// ── delegated-api-key.test.ts (step 1b half) ──

	/// The key may only send from news.acme.com.
	fn restricted_scope() -> SenderScope {
		SenderScope::from_entries([ScopeEntry {
			domain: "news.acme.com".into(),
			email: None,
			domain_deleted: false,
		}])
	}

	/// The pipeline path after auth resolved the delegated key.
	fn internal_send(from: &str, delegated: Option<&str>) -> Result<(), ApiError> {
		if let Some(key) = scoped_api_key_id(true, None, delegated) {
			assert_eq!(key, "key_restricted");
			check_scope_allows_from(&restricted_scope(), from)?;
		}
		Ok(())
	}

	#[test]
	fn allowed_from_on_a_domain_the_key_may_use() {
		assert!(internal_send("Acme <hello@news.acme.com>", Some("key_restricted")).is_ok());
	}

	#[test]
	fn denied_from_on_another_org_domain_is_403() {
		let err = internal_send("ceo@acme.com", Some("key_restricted")).unwrap_err();
		assert_eq!(err.status.as_u16(), 403);
		assert_eq!(
			err.body.message,
			"API key is not allowed to send from this address"
		);
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"This API key is restricted to specific domains or addresses, and ceo@acme.com is not one of them"
			)
		);
	}

	#[test]
	fn no_delegated_key_is_an_unchanged_system_send() {
		assert!(internal_send("ceo@acme.com", None).is_ok());
	}

	#[test]
	fn unrestricted_keys_pass() {
		assert!(check_scope_allows_from(&SenderScope::All, "anyone@anywhere.io").is_ok());
	}
}
