//! What a restricted API key may read.
//!
//! An API key with `api_key_scope` rows may only send from the listed
//! domains or exact addresses (`packages/db/src/api-key-scope.ts`). Reads
//! follow the same rule: such a key only sees emails *sent from* an address
//! it could send from, and is refused organization-wide data (the audit log,
//! live updates, contact history, the onboarding handoff). Sessions, OAuth
//! tokens and keys without scope rows see everything, exactly as before.

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{
	ApiError, ApiResult,
	auth::{AuthContext, AuthType},
};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::errors;

/// The emails a caller may read, by sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmailScope {
	/// Sessions, OAuth tokens and unrestricted API keys.
	All,
	/// A restricted API key: only emails whose sender is on one of `domains`
	/// or is one of `addresses`. Both are lowercased; entries on deleted
	/// domains are left out, so they never match (the key stays restricted).
	Senders {
		domains: Vec<String>,
		addresses: Vec<String>,
	},
}

impl EmailScope {
	pub fn is_restricted(&self) -> bool {
		matches!(self, Self::Senders { .. })
	}

	/// `scopeAllowsAddress`: whether an email sent from `from` (a bare
	/// address or `Name <address>`) is visible. Queries use
	/// [`EmailScope::push_filter`]; this is its reference, and the tests
	/// check the SQL against it in Postgres.
	#[cfg(test)]
	pub fn allows_sender(&self, from: &str) -> bool {
		let Self::Senders { domains, addresses } = self else {
			return true;
		};
		let address = sender_address(from).to_lowercase();
		let Some(at) = address.rfind('@').filter(|&at| at > 0) else {
			return false;
		};
		let domain = &address[at + 1..];
		!domain.is_empty()
			&& (domains.iter().any(|allowed| allowed == domain) || addresses.contains(&address))
	}

	/// ` AND <sender of email_log_column is allowed>`; nothing for
	/// [`EmailScope::All`]. `from_email` is the `email_log.from_email` column
	/// expression, e.g. `email_log.from_email` or `l.from_email`.
	pub fn push_filter<'a>(&'a self, qb: &mut QueryBuilder<'a, Postgres>, from_email: &str) {
		let Self::Senders { domains, addresses } = self else {
			return;
		};
		let address = format!("lower({})", sender_address_sql(from_email));
		qb.push(format_args!(" AND ({address} = ANY("))
			.push_bind(addresses)
			.push(format_args!(
				") OR substring({address} from '^.+@([^@]+)$') = ANY("
			))
			.push_bind(domains)
			.push("))");
	}
}

/// The address of `Name <address>`, or the whole value, trimmed: how the
/// email service's `parseFromEmail` reads a From value.
pub fn sender_address(from: &str) -> &str {
	static ANGLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(ANGLED_ADDRESS).unwrap());
	ANGLED
		.captures(from)
		.and_then(|captures| captures.get(1))
		.map_or(from, |address| address.as_str())
		.trim()
}

/// `/<([^<>]+@[^<>]+)>/`, shared by the Rust and SQL readings so they agree.
const ANGLED_ADDRESS: &str = "<([^<>]+@[^<>]+)>";

/// [`sender_address`] in SQL, over a column expression.
pub fn sender_address_sql(column: &str) -> String {
	format!("btrim(coalesce(substring({column} from '{ANGLED_ADDRESS}'), {column}))")
}

/// The caller's scope. Only API keys can be restricted.
pub async fn load(db: &PgPool, ctx: &AuthContext) -> sqlx::Result<EmailScope> {
	let api_key_id = match (ctx.auth_type, ctx.api_key_id.as_deref()) {
		(AuthType::Apikey, Some(id)) => id,
		_ => return Ok(EmailScope::All),
	};
	let rows: Vec<(String, Option<String>, bool)> = sqlx::query_as(
		"SELECT lower(btrim(d.domain)), lower(btrim(s.email)), d.deleted_at IS NOT NULL \
		 FROM api_key_scope s JOIN domain d ON d.id = s.domain_id WHERE s.api_key_id = $1",
	)
	.bind(api_key_id)
	.fetch_all(db)
	.await?;
	Ok(from_rows(rows))
}

/// `(domain, email, domain deleted)` rows → scope. No rows: unrestricted.
fn from_rows(rows: Vec<(String, Option<String>, bool)>) -> EmailScope {
	if rows.is_empty() {
		return EmailScope::All;
	}
	let mut domains = Vec::new();
	let mut addresses = Vec::new();
	for (domain, email, deleted) in rows {
		match (deleted, email) {
			(true, _) => {}
			(false, Some(email)) => addresses.push(email),
			(false, None) => domains.push(domain),
		}
	}
	EmailScope::Senders { domains, addresses }
}

/// The caller's scope, as a handler needs it.
pub async fn email_scope(db: &PgPool, ctx: &AuthContext) -> ApiResult<EmailScope> {
	load(db, ctx).await.map_err(ApiError::internal)
}

/// 403 for a restricted API key on an endpoint that exposes data of the
/// whole organization. `what` names the endpoint in the error.
pub async fn require_full_access(db: &PgPool, ctx: &AuthContext, what: &str) -> ApiResult<()> {
	if email_scope(db, ctx).await?.is_restricted() {
		return Err(errors::restricted_api_key(what));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn restricted(domains: &[&str], addresses: &[&str]) -> EmailScope {
		EmailScope::Senders {
			domains: domains.iter().map(|d| d.to_string()).collect(),
			addresses: addresses.iter().map(|a| a.to_string()).collect(),
		}
	}

	#[test]
	fn unrestricted_sees_every_sender() {
		assert!(!EmailScope::All.is_restricted());
		assert!(EmailScope::All.allows_sender("anyone@anywhere.test"));
		assert_eq!(from_rows(Vec::new()), EmailScope::All);
	}

	#[test]
	fn restricted_keys_see_their_domains_and_addresses_only() {
		let scope = restricted(&["acme.test"], &["billing@other.test"]);
		assert!(scope.is_restricted());
		assert!(scope.allows_sender("hello@acme.test"));
		assert!(scope.allows_sender("Acme <HELLO@ACME.TEST>"));
		assert!(scope.allows_sender("  billing@other.test "));
		assert!(!scope.allows_sender("support@other.test"));
		assert!(!scope.allows_sender("hello@sub.acme.test"));
		assert!(!scope.allows_sender("acme.test"));
		assert!(!scope.allows_sender("@acme.test"));
		assert!(!scope.allows_sender("x@"));
		// The display name cannot smuggle in an allowed address.
		assert!(!scope.allows_sender("\"hello@acme.test\" <evil@evil.test>"));
	}

	#[test]
	fn deleted_domains_keep_a_key_restricted_but_never_match() {
		let scope = from_rows(vec![
			("gone.test".into(), None, true),
			("acme.test".into(), Some("a@acme.test".into()), false),
		]);
		assert_eq!(scope, restricted(&[], &["a@acme.test"]));
		assert!(!scope.allows_sender("x@gone.test"));
		let only_deleted = from_rows(vec![("gone.test".into(), None, true)]);
		assert!(only_deleted.is_restricted());
		assert!(!only_deleted.allows_sender("x@gone.test"));
	}

	#[test]
	fn sender_address_matches_the_email_service() {
		assert_eq!(
			sender_address("Reloop <onboarding@x.test>"),
			"onboarding@x.test"
		);
		assert_eq!(sender_address("  a@b.c "), "a@b.c");
		assert_eq!(sender_address("\"a@b.c\" <d@e.f>"), "d@e.f");
		assert_eq!(sender_address("<not an address>"), "<not an address>");
	}

	#[test]
	fn the_sql_filter_binds_both_lists() {
		let scope = restricted(&["acme.test"], &[]);
		let mut qb = QueryBuilder::new("SELECT 1 FROM email_log WHERE true");
		scope.push_filter(&mut qb, "email_log.from_email");
		let sql = qb.sql();
		assert!(sql.contains("= ANY($1)"), "{sql}");
		assert!(sql.contains("= ANY($2)"), "{sql}");
		let mut all = QueryBuilder::new("SELECT 1");
		EmailScope::All.push_filter(&mut all, "email_log.from_email");
		assert_eq!(all.sql(), "SELECT 1");
	}
}
