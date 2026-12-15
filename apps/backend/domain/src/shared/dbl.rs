//! Spamhaus DBL check (`packages/db/src/spamhaus-dbl.ts`, copied from the
//! workflow service's `domain_verification/dbl.rs`): a spam, phish,
//! malware or botnet listing blocks sending through the admin block columns
//! with source `spamhaus`; a later clean answer lifts only that block, never
//! one an admin placed.
//!
//! Fail-open: timeouts, refused queries and RFC 5782 error codes leave the
//! domain as it is. "Abused legit" codes (127.0.1.1xx) do not block.
//! Spamhaus refuses public resolvers, so this uses `DNSBL_RESOLVERS` or the
//! system resolver (`DnsResolver::dnsbl`), or Spamhaus DQS when
//! `SPAMHAUS_DQS_KEY` is set. The DQS key is part of the query name: never
//! log query names.

use std::net::Ipv4Addr;

use chrono::NaiveDateTime;
use reloop_dns::{DnsResolver, Lookup, psl, verify::is_local};
use sqlx::{PgPool, Row};

use crate::shared::rows::now;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DblCategory {
	Spam,
	Phish,
	Malware,
	Botnet,
}

impl DblCategory {
	fn label(self) -> &'static str {
		match self {
			Self::Spam => "a spam domain",
			Self::Phish => "a phishing domain",
			Self::Malware => "a malware domain",
			Self::Botnet => "a botnet domain",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DblLookup {
	Listed {
		name: String,
		categories: Vec<DblCategory>,
	},
	Clean,
	Error(String),
}

const DELIST_URL: &str = "https://check.spamhaus.org";

/// `dblZone`.
pub fn dbl_zone(dqs_key: Option<&str>) -> String {
	match dqs_key.map(str::trim).filter(|k| !k.is_empty()) {
		Some(key) => format!("{key}.dbl.dq.spamhaus.net"),
		None => "dbl.spamhaus.org".to_string(),
	}
}

/// `dblQueryNames`: the sending name plus its registrable domain.
pub fn dbl_query_names(domain_name: &str) -> Vec<String> {
	let lowered = domain_name.trim().to_lowercase();
	let name = lowered.strip_suffix('.').unwrap_or(&lowered).to_string();
	let mut names = Vec::new();
	if !name.is_empty() {
		names.push(name.clone());
	}
	if let Some(registrable) = psl::registrable_domain(&name)
		&& !names.contains(&registrable)
	{
		names.push(registrable);
	}
	names
}

/// `classifyDblAnswer`.
pub fn classify_dbl_answer(addresses: &[Ipv4Addr]) -> Result<Vec<DblCategory>, String> {
	let mut categories = Vec::new();
	for ip in addresses {
		let category = match ip.octets() {
			[127, 0, 1, 2] => DblCategory::Spam,
			[127, 0, 1, 4] => DblCategory::Phish,
			[127, 0, 1, 5] => DblCategory::Malware,
			[127, 0, 1, 6] => DblCategory::Botnet,
			_ => continue,
		};
		if !categories.contains(&category) {
			categories.push(category);
		}
	}
	if !categories.is_empty() {
		return Ok(categories);
	}
	if let Some(code) = addresses
		.iter()
		.find(|ip| matches!(ip.octets(), [127, 255, 255, _] | [127, 0, 1, 255]))
	{
		return Err(if code.octets() == [127, 255, 255, 254] {
			"Spamhaus refused the resolver (127.255.255.254); use a non-public resolver or SPAMHAUS_DQS_KEY".into()
		} else {
			format!("Spamhaus returned error code {code}")
		});
	}
	Ok(Vec::new())
}

/// `lookupSpamhausDbl`.
pub async fn lookup(
	resolver: &DnsResolver,
	zone: &str,
	domain_name: &str,
	production: bool,
) -> DblLookup {
	if is_local(domain_name, production) {
		return DblLookup::Clean;
	}
	let names = dbl_query_names(domain_name);
	let answers = futures_util::future::join_all(names.iter().map(|name| async move {
		let outcome = match resolver.a_unfiltered(&format!("{name}.{zone}")).await {
			Lookup::Answer(ips) => classify_dbl_answer(&ips),
			Lookup::NoData | Lookup::NxDomain => Ok(Vec::new()),
			Lookup::Failed(failure) => Err(format!(
				"Spamhaus DBL query failed ({})",
				failure.node_code()
			)),
		};
		(name.clone(), outcome)
	}))
	.await;
	if let Some((name, Ok(categories))) = answers
		.iter()
		.find(|(_, outcome)| outcome.as_ref().is_ok_and(|c| !c.is_empty()))
	{
		return DblLookup::Listed {
			name: name.clone(),
			categories: categories.clone(),
		};
	}
	if let Some((_, Err(error))) = answers.iter().find(|(_, outcome)| outcome.is_err()) {
		return DblLookup::Error(error.clone());
	}
	DblLookup::Clean
}

/// `dblBlockMessage`.
pub fn block_message(name: &str, categories: &[DblCategory]) -> String {
	let label = categories
		.iter()
		.map(|c| c.label())
		.collect::<Vec<_>>()
		.join(" and ");
	format!(
		"Spamhaus lists {name} on its Domain Block List as {label}. Request removal at {DELIST_URL}, then verify the domain again to restore sending."
	)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DblOutcome {
	Blocked,
	Unblocked,
	Unchanged,
	LookupFailed,
}

impl DblOutcome {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Blocked => "blocked",
			Self::Unblocked => "unblocked",
			Self::Unchanged => "unchanged",
			Self::LookupFailed => "lookup_failed",
		}
	}
}

/// `applySpamhausDblCheck` with a finished lookup. Never fails: a failed
/// write is `LookupFailed`.
pub async fn apply(db: &PgPool, domain_id: &str, result: &DblLookup) -> DblOutcome {
	match apply_inner(db, domain_id, result).await {
		Ok(outcome) => outcome,
		Err(error) => {
			tracing::warn!(domain_id, error = %error, "Spamhaus DBL update failed");
			DblOutcome::LookupFailed
		}
	}
}

async fn apply_inner(db: &PgPool, domain_id: &str, result: &DblLookup) -> sqlx::Result<DblOutcome> {
	let (name, categories) = match result {
		DblLookup::Error(_) => return Ok(DblOutcome::LookupFailed),
		DblLookup::Listed { name, categories } => (Some(name), categories.as_slice()),
		DblLookup::Clean => (None, &[][..]),
	};
	let Some(block) = sending_block(db, domain_id).await? else {
		return Ok(DblOutcome::Unchanged);
	};
	if let Some(name) = name {
		// An admin block outranks the automatic one; leave it alone.
		if block.blocked_at.is_some() && block.source.as_deref() != Some("spamhaus") {
			return Ok(DblOutcome::Unchanged);
		}
		let message = block_message(name, categories);
		if block.blocked_at.is_some() && block.message.as_deref() == Some(message.as_str()) {
			return Ok(DblOutcome::Unchanged);
		}
		set_spamhaus_block(db, domain_id, block.blocked_at, &message).await?;
		return Ok(DblOutcome::Blocked);
	}
	if block.blocked_at.is_some() && block.source.as_deref() == Some("spamhaus") {
		clear_spamhaus_block(db, domain_id).await?;
		return Ok(DblOutcome::Unblocked);
	}
	Ok(DblOutcome::Unchanged)
}

/// The admin sending-block columns.
#[derive(Debug, Clone)]
pub struct SendingBlock {
	pub blocked_at: Option<NaiveDateTime>,
	pub message: Option<String>,
	pub source: Option<String>,
}

pub async fn sending_block(db: &PgPool, domain_id: &str) -> sqlx::Result<Option<SendingBlock>> {
	let row = sqlx::query(
		"SELECT sending_blocked_at, sending_blocked_message, sending_blocked_source FROM domain WHERE id = $1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(SendingBlock {
			blocked_at: row.try_get("sending_blocked_at")?,
			message: row.try_get("sending_blocked_message")?,
			source: row.try_get("sending_blocked_source")?,
		})
	})
	.transpose()
}

pub async fn set_spamhaus_block(
	db: &PgPool,
	domain_id: &str,
	existing: Option<NaiveDateTime>,
	message: &str,
) -> sqlx::Result<()> {
	let now = now();
	sqlx::query(
		"UPDATE domain SET sending_blocked_at = $2, sending_blocked_message = $3, \
		 sending_blocked_source = 'spamhaus', updated_at = $4 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(existing.unwrap_or(now))
	.bind(message)
	.bind(now)
	.execute(db)
	.await?;
	Ok(())
}

pub async fn clear_spamhaus_block(db: &PgPool, domain_id: &str) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET sending_blocked_at = NULL, sending_blocked_message = NULL, \
		 sending_blocked_source = NULL, updated_at = $2 WHERE id = $1 AND sending_blocked_source = 'spamhaus'",
	)
	.bind(domain_id)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// What `applySpamhausDblCheck` needs to run a lookup.
#[derive(Clone)]
pub struct DblChecker {
	/// `DnsResolver::dnsbl(DNSBL_RESOLVERS)`: Spamhaus refuses public
	/// resolvers.
	pub resolver: DnsResolver,
	/// `dblZone(SPAMHAUS_DQS_KEY)`.
	pub zone: String,
	/// `NODE_ENV` is production (no `isLocal` shortcut).
	pub production: bool,
}

impl DblChecker {
	pub fn from_env(production: bool) -> Self {
		Self {
			resolver: DnsResolver::dnsbl(std::env::var("DNSBL_RESOLVERS").ok().as_deref()),
			zone: dbl_zone(std::env::var("SPAMHAUS_DQS_KEY").ok().as_deref()),
			production,
		}
	}
}

/// `applySpamhausDblCheck({ domainId, domainName })`: look the domain up on
/// the DBL and apply or lift its Spamhaus block. Never fails: a failed
/// lookup or write is [`DblOutcome::LookupFailed`], so callers (domain
/// creation, verification, relay setup) carry on.
pub async fn apply_spamhaus_dbl_check(
	db: &PgPool,
	checker: &DblChecker,
	domain_id: &str,
	domain_name: &str,
) -> (DblOutcome, DblLookup) {
	let result = lookup(
		&checker.resolver,
		&checker.zone,
		domain_name,
		checker.production,
	)
	.await;
	let outcome = apply(db, domain_id, &result).await;
	(outcome, result)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ip(s: &str) -> Ipv4Addr {
		s.parse().unwrap()
	}

	#[test]
	fn classifies_like_typescript() {
		assert_eq!(
			classify_dbl_answer(&[ip("127.0.1.2"), ip("127.0.1.4"), ip("127.0.1.2")]),
			Ok(vec![DblCategory::Spam, DblCategory::Phish])
		);
		// Abused-legit and unknown codes are not listings.
		assert_eq!(classify_dbl_answer(&[ip("127.0.1.102")]), Ok(vec![]));
		assert_eq!(
			classify_dbl_answer(&[ip("127.255.255.254")]),
			Err("Spamhaus refused the resolver (127.255.255.254); use a non-public resolver or SPAMHAUS_DQS_KEY".into())
		);
		assert_eq!(
			classify_dbl_answer(&[ip("127.0.1.255")]),
			Err("Spamhaus returned error code 127.0.1.255".into())
		);
	}

	#[test]
	fn names_zone_and_message() {
		assert_eq!(
			dbl_query_names("Send.Example.co.uk."),
			["send.example.co.uk", "example.co.uk"]
		);
		assert_eq!(dbl_query_names("example.com"), ["example.com"]);
		assert_eq!(dbl_zone(None), "dbl.spamhaus.org");
		assert_eq!(dbl_zone(Some("  ")), "dbl.spamhaus.org");
		assert_eq!(dbl_zone(Some("k1")), "k1.dbl.dq.spamhaus.net");
		assert_eq!(
			block_message("x.com", &[DblCategory::Spam, DblCategory::Botnet]),
			"Spamhaus lists x.com on its Domain Block List as a spam domain and a botnet domain. Request removal at https://check.spamhaus.org, then verify the domain again to restore sending."
		);
	}
}
