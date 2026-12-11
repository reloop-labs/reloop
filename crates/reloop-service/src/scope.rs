//! Restricted API keys' from-address scope (`@reloop/db/api-key-scope`).
//!
//! A key with no `api_key_scope` rows has full access. A key with rows may
//! only use the listed domains (any address on them) or the listed exact
//! addresses. Entries on soft-deleted domains keep the key restricted but
//! never match, so deleting every scoped domain leaves a key that can send
//! from nothing.
//!
//! Campaigns use it to 403 a restricted key whose campaign `from` is outside
//! its scope ([`SenderScope::allows_address`]) and to list only in-scope
//! campaigns ([`SenderScope::push_address_filter`]).

use sqlx::{PgExecutor, Postgres, QueryBuilder};

use crate::auth::AuthContext;

/// What a caller may send from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenderScope {
	/// Sessions, OAuth, internal calls and keys without scope rows.
	All,
	/// A key with scope rows. Lists are lowercased and trimmed; entries on
	/// deleted domains are dropped. `addresses` only holds addresses whose
	/// domain is their entry's domain (others could never match).
	Restricted {
		domains: Vec<String>,
		addresses: Vec<String>,
	},
}

/// One `api_key_scope` row joined with its domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeEntry {
	/// The domain name.
	pub domain: String,
	/// An exact address, or `None` for every address on the domain.
	pub email: Option<String>,
	pub domain_deleted: bool,
}

/// `normalizeAddress`: JS `trim()` then lowercase.
pub fn normalize_address(address: &str) -> String {
	js_trim(address).to_lowercase()
}

/// JavaScript's `String.prototype.trim`: ECMAScript white space and line
/// terminators (which differ from Rust's `char::is_whitespace` on U+0085
/// and U+FEFF).
pub fn js_trim(value: &str) -> &str {
	value.trim_matches(is_js_whitespace)
}

fn is_js_whitespace(c: char) -> bool {
	matches!(
		c,
		'\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
			..='\u{200a}'
				| '\u{2028}'
				| '\u{2029}'
				| '\u{202f}'
				| '\u{205f}'
				| '\u{3000}'
				| '\u{feff}'
	)
}

/// The domain of a bare address: the text after the last `@`, when there
/// is at least one character before it and the domain is not empty.
fn address_domain(address: &str) -> Option<&str> {
	let at = address.rfind('@')?;
	(at > 0 && at + 1 < address.len()).then(|| &address[at + 1..])
}

impl SenderScope {
	/// Builds the scope from a key's rows (no rows: [`SenderScope::All`]).
	pub fn from_entries(entries: impl IntoIterator<Item = ScopeEntry>) -> Self {
		let mut any = false;
		let mut domains = Vec::new();
		let mut addresses = Vec::new();
		for entry in entries {
			any = true;
			if entry.domain_deleted {
				continue;
			}
			let domain = normalize_address(&entry.domain);
			match entry.email.as_deref().map(normalize_address) {
				None => domains.push(domain),
				Some(email) => {
					if address_domain(&email) == Some(domain.as_str()) {
						addresses.push(email);
					}
				}
			}
		}
		if !any {
			return Self::All;
		}
		domains.sort_unstable();
		domains.dedup();
		addresses.sort_unstable();
		addresses.dedup();
		Self::Restricted { domains, addresses }
	}

	pub fn is_restricted(&self) -> bool {
		matches!(self, Self::Restricted { .. })
	}

	/// `scopeAllowsAddress`: whether `address` (a bare address, as stored in
	/// `campaign.from_email`) may be used. Always true for
	/// [`SenderScope::All`].
	pub fn allows_address(&self, address: &str) -> bool {
		let Self::Restricted { domains, addresses } = self else {
			return true;
		};
		let address = normalize_address(address);
		let Some(domain) = address_domain(&address) else {
			return false;
		};
		domains.iter().any(|d| d == domain) || addresses.contains(&address)
	}

	/// Appends ` AND <column is in scope>` (`campaignScopeFilter`); nothing
	/// for [`SenderScope::All`], ` AND false` for a key whose every entry is
	/// on a deleted domain. `column` is a trusted SQL expression such as
	/// `campaign.from_email`; the scope values are bound.
	///
	/// Agrees with [`Self::allows_address`] for addresses without leading or
	/// trailing non-space white space (SQL `trim` only strips spaces, as the
	/// TS filter did).
	pub fn push_address_filter<'a>(&'a self, qb: &mut QueryBuilder<'a, Postgres>, column: &str) {
		let Self::Restricted { domains, addresses } = self else {
			return;
		};
		if domains.is_empty() && addresses.is_empty() {
			qb.push(" AND false");
			return;
		}
		let address = format!("lower(trim({column}))");
		// `_%@%`: a character before some `@`, i.e. before the last one.
		qb.push(format_args!(
			" AND ({address} LIKE '_%@%' AND (substring({address} from '@([^@]*)$') = ANY("
		))
		.push_bind(domains)
		.push(format_args!(") OR {address} = ANY("))
		.push_bind(addresses)
		.push(")))");
	}
}

/// Loads the scope of API key `api_key_id`.
pub async fn load<'c>(db: impl PgExecutor<'c>, api_key_id: &str) -> sqlx::Result<SenderScope> {
	let rows: Vec<(String, Option<String>, bool)> = sqlx::query_as(
		"SELECT d.domain, s.email, d.deleted_at IS NOT NULL \
		 FROM api_key_scope s JOIN domain d ON d.id = s.domain_id WHERE s.api_key_id = $1",
	)
	.bind(api_key_id)
	.fetch_all(db)
	.await?;
	Ok(SenderScope::from_entries(rows.into_iter().map(
		|(domain, email, domain_deleted)| ScopeEntry {
			domain,
			email: email.filter(|e| !e.is_empty()),
			domain_deleted,
		},
	)))
}

/// The caller's scope (`loadCallerScope`). Any context carrying an API key
/// id is checked, whatever its auth type: extra restriction is the safe
/// side. Without one the caller is unrestricted.
pub async fn for_caller<'c>(
	db: impl PgExecutor<'c>,
	ctx: &AuthContext,
) -> sqlx::Result<SenderScope> {
	match ctx.api_key_id.as_deref().filter(|id| !id.is_empty()) {
		Some(id) => load(db, id).await,
		None => Ok(SenderScope::All),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn entry(domain: &str, email: Option<&str>, deleted: bool) -> ScopeEntry {
		ScopeEntry {
			domain: domain.into(),
			email: email.map(Into::into),
			domain_deleted: deleted,
		}
	}

	#[test]
	fn no_rows_is_unrestricted() {
		let scope = SenderScope::from_entries([]);
		assert_eq!(scope, SenderScope::All);
		assert!(scope.allows_address("anyone@anywhere.test"));
		assert!(scope.allows_address("not an address"));
	}

	/// The cases of `scopeAllowsAddress` in packages/db.
	#[test]
	fn matches_the_typescript_check() {
		let scope = SenderScope::from_entries([
			entry("Acme.test", None, false),
			entry("other.test", Some(" Billing@Other.test "), false),
		]);
		assert!(scope.is_restricted());
		assert!(scope.allows_address("hello@acme.test"));
		assert!(scope.allows_address("  HELLO@ACME.TEST\u{feff}"));
		assert!(scope.allows_address("billing@other.test"));
		assert!(!scope.allows_address("support@other.test"));
		assert!(!scope.allows_address("hello@sub.acme.test"));
		assert!(!scope.allows_address("acme.test"));
		assert!(!scope.allows_address("@acme.test"));
		assert!(!scope.allows_address("x@"));
		// The last "@" decides the domain.
		assert!(scope.allows_address("a@evil.test@acme.test"));
		assert!(!scope.allows_address("a@acme.test@evil.test"));
		// Display names are not parsed: the from column holds a bare address.
		assert!(!scope.allows_address("Acme <hello@acme.test>"));
	}

	#[test]
	fn deleted_domains_keep_the_key_restricted() {
		let scope = SenderScope::from_entries([entry("gone.test", None, true)]);
		assert!(scope.is_restricted());
		assert!(!scope.allows_address("a@gone.test"));
		let mut qb = QueryBuilder::new("SELECT 1 WHERE true");
		scope.push_address_filter(&mut qb, "c.from_email");
		assert!(qb.sql().ends_with(" AND false"));
	}

	#[test]
	fn an_address_off_its_domain_never_matches() {
		let scope = SenderScope::from_entries([entry("acme.test", Some("a@evil.test"), false)]);
		assert!(!scope.allows_address("a@evil.test"));
	}

	#[test]
	fn js_trim_matches_javascript() {
		assert_eq!(js_trim("\u{feff}\u{a0} a \u{2028}"), "a");
		// U+0085 is not white space in JS.
		assert_eq!(js_trim("\u{85}a"), "\u{85}a");
	}

	#[test]
	fn unrestricted_adds_no_filter() {
		let mut qb = QueryBuilder::new("SELECT 1");
		SenderScope::All.push_address_filter(&mut qb, "c.from_email");
		assert_eq!(qb.sql(), "SELECT 1");
	}

	/// The SQL filter against the Rust check, in the local Postgres.
	#[tokio::test]
	async fn sql_filter_agrees_with_allows_address() {
		let url = crate::config::env_or(
			"PG_URL",
			"postgresql://reloop:reloop123@localhost:5432/reloop",
		);
		let Ok(db) = crate::db::connect_lazy(&url) else {
			return;
		};
		if crate::db::ping(&db).await.is_err() {
			eprintln!("skipping: local Postgres not reachable");
			return;
		}
		let scope = SenderScope::from_entries([
			entry("acme.test", None, false),
			entry("other.test", Some("billing@other.test"), false),
			entry("gone.test", None, true),
		]);
		let candidates = [
			"hello@acme.test",
			" HELLO@ACME.TEST ",
			"billing@other.test",
			"BILLING@other.test",
			"support@other.test",
			"hello@sub.acme.test",
			"acme.test",
			"@acme.test",
			"x@",
			"a@evil.test@acme.test",
			"a@acme.test@evil.test",
			"x@gone.test",
			"",
		];
		for candidate in candidates {
			let mut qb = QueryBuilder::new("SELECT count(*) FROM (SELECT ");
			qb.push_bind(candidate)
				.push("::text AS from_email) c WHERE true");
			scope.push_address_filter(&mut qb, "c.from_email");
			let count: i64 = qb.build_query_scalar().fetch_one(&db).await.unwrap();
			assert_eq!(
				count == 1,
				scope.allows_address(candidate),
				"disagree on {candidate:?}"
			);
		}
	}
}
