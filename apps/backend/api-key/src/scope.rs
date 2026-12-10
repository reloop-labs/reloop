//! API key access restrictions ("scope").
//!
//! A key with no `api_key_scope` rows has full access. A key with rows may
//! only send from (and open mailboxes on) the listed domains or addresses.

use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;
use reloop_service::{
	ApiError, ApiResult,
	auth::{AuthContext, AuthType},
};
use sqlx::PgPool;

use crate::{db, db::ScopeRow, errors, models::ScopeInput};

pub const MAX_SCOPE_ENTRIES: usize = 100;

static EMAIL_PATTERN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[^\s@<>]+@[^\s@<>]+$").unwrap());

/// Lowercased and trimmed, as addresses and domains are compared.
pub fn normalize_address(address: &str) -> String {
	address.trim().to_lowercase()
}

/// Validates requested restrictions against the organization's domains
/// (`domain_names`: id → domain name) and normalizes them. A whole-domain
/// entry absorbs specific addresses on the same domain.
pub fn normalize_scope_rows(
	input: &[ScopeInput],
	domain_names: &HashMap<String, String>,
) -> Result<Vec<ScopeRow>, ApiError> {
	// Vecs, not sets, so rows keep the order they were requested in.
	let mut whole_domains: Vec<&str> = Vec::new();
	let mut addresses: Vec<(&str, Vec<String>)> = Vec::new();
	for entry in input {
		let Some(domain_name) = domain_names.get(&entry.domain_id) else {
			return Err(errors::invalid_scope(format!(
				"Domain {} does not exist in this organization",
				entry.domain_id
			)));
		};
		let requested = entry.email.as_deref().filter(|e| !e.trim().is_empty());
		let Some(requested) = requested else {
			if !whole_domains.contains(&entry.domain_id.as_str()) {
				whole_domains.push(&entry.domain_id);
			}
			continue;
		};
		let email = normalize_address(requested);
		if !EMAIL_PATTERN.is_match(&email) {
			return Err(errors::invalid_scope(format!(
				"{requested} is not a valid email address"
			)));
		}
		let at = email.rfind('@').unwrap_or_default();
		if &email[at + 1..] != domain_name {
			return Err(errors::invalid_scope(format!(
				"{email} is not an address on {domain_name}"
			)));
		}
		match addresses.iter_mut().find(|(id, _)| *id == entry.domain_id) {
			Some((_, list)) if list.contains(&email) => {}
			Some((_, list)) => list.push(email),
			None => addresses.push((&entry.domain_id, vec![email])),
		}
	}

	let mut rows: Vec<ScopeRow> = whole_domains
		.iter()
		.map(|id| ScopeRow {
			domain_id: id.to_string(),
			email: None,
		})
		.collect();
	for (domain_id, list) in addresses {
		if whole_domains.contains(&domain_id) {
			continue;
		}
		rows.extend(list.into_iter().map(|email| ScopeRow {
			domain_id: domain_id.to_string(),
			email: Some(email),
		}));
	}
	Ok(rows)
}

/// Checks requested restrictions against the organization's live domains
/// and normalizes them (see [`normalize_scope_rows`]).
pub async fn normalize_scope_input(
	db: &PgPool,
	organization_id: &str,
	input: &[ScopeInput],
) -> ApiResult<Vec<ScopeRow>> {
	if input.len() > MAX_SCOPE_ENTRIES {
		return Err(errors::invalid_scope(format!(
			"At most {MAX_SCOPE_ENTRIES} entries are allowed"
		)));
	}
	if input.is_empty() {
		return Ok(Vec::new());
	}
	let mut domain_ids: Vec<String> = Vec::new();
	for entry in input {
		if !domain_ids.contains(&entry.domain_id) {
			domain_ids.push(entry.domain_id.clone());
		}
	}
	let domains = db::organization_domains(db, organization_id, &domain_ids)
		.await
		.map_err(ApiError::internal)?;
	let names: HashMap<String, String> = domains
		.into_iter()
		.map(|(id, domain)| (id, normalize_address(&domain)))
		.collect();
	normalize_scope_rows(input, &names)
}

/// A key with access restrictions must not manage API keys: it could
/// otherwise create an unrestricted key and escape its own restrictions.
pub async fn assert_can_manage_api_keys(db: &PgPool, ctx: &AuthContext) -> ApiResult<()> {
	let Some(api_key_id) = ctx.api_key_id.as_deref().filter(|id| !id.is_empty()) else {
		return Ok(());
	};
	if ctx.auth_type != AuthType::Apikey {
		return Ok(());
	}
	if db::api_key_is_restricted(db, api_key_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::cannot_manage_api_keys());
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn input(domain_id: &str, email: Option<&str>) -> ScopeInput {
		ScopeInput {
			domain_id: domain_id.into(),
			email: email.map(Into::into),
		}
	}

	fn row(domain_id: &str, email: Option<&str>) -> ScopeRow {
		ScopeRow {
			domain_id: domain_id.into(),
			email: email.map(Into::into),
		}
	}

	fn domains() -> HashMap<String, String> {
		[("d1", "example.com"), ("d2", "other.io")]
			.into_iter()
			.map(|(id, name)| (id.to_string(), name.to_string()))
			.collect()
	}

	#[test]
	fn normalizes_addresses() {
		assert_eq!(normalize_address("  Ops@Example.COM "), "ops@example.com");
	}

	#[test]
	fn whole_domain_absorbs_addresses_and_duplicates_collapse() {
		let rows = normalize_scope_rows(
			&[
				input("d2", Some(" A@Other.io")),
				input("d1", Some("x@example.com")),
				input("d2", Some("a@other.io")),
				input("d1", None),
				input("d2", Some("b@other.io")),
				input("d1", Some("  ")),
			],
			&domains(),
		)
		.unwrap();
		assert_eq!(
			rows,
			vec![
				row("d1", None),
				row("d2", Some("a@other.io")),
				row("d2", Some("b@other.io")),
			]
		);
	}

	#[test]
	fn rejects_foreign_domains_and_bad_addresses() {
		let error = normalize_scope_rows(&[input("nope", None)], &domains()).unwrap_err();
		assert_eq!(error.status.as_u16(), 400);
		assert_eq!(error.body.message, "Invalid API key access restrictions");
		assert_eq!(
			error.body.why.as_deref(),
			Some("Domain nope does not exist in this organization")
		);

		let error =
			normalize_scope_rows(&[input("d1", Some("not an address"))], &domains()).unwrap_err();
		assert_eq!(
			error.body.why.as_deref(),
			Some("not an address is not a valid email address")
		);

		let error =
			normalize_scope_rows(&[input("d1", Some("A@Other.io"))], &domains()).unwrap_err();
		assert_eq!(
			error.body.why.as_deref(),
			Some("a@other.io is not an address on example.com")
		);
	}

	#[test]
	fn empty_input_means_full_access() {
		assert!(normalize_scope_rows(&[], &domains()).unwrap().is_empty());
	}
}
