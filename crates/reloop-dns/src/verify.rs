//! DNS record checks for verification (promoted from the workflow
//! service's `domain_verification/dns.rs`, which keeps its own copy), a port of
//! `packages/dns/src/{verify-records,authoritative,is-local}.ts`.
//!
//! Each check asks two sources at once, the zone's own nameservers and the
//! configured recursive resolvers (`DNS_RESOLVERS`, default Google), and
//! resolves on the first match, so a fresh authoritative answer never waits
//! on a slow or stale public resolver. Sources are judged separately: merging
//! them could pair a stale cached SPF with the new one and fail the
//! duplicate check.
//!
//! Lookups go through `reloop_dns::DnsResolver`: explicit servers only (no
//! `/etc/resolv.conf`, so internal names never resolve), FQDN queries,
//! deadlines, private `A`/`AAAA` answers dropped. A zone whose nameservers
//! resolve to private addresses is therefore never queried.

use std::{
	collections::HashMap,
	future::Future,
	net::IpAddr,
	pin::Pin,
	sync::Mutex,
	time::{Duration, Instant},
};

use crate::{
	DnsResolver, Lookup, MxRecord, ResolverSettings,
	name::{DEFAULT_DNS_RESOLVERS, candidate_zones, parse_resolvers},
};
use futures_util::{StreamExt, stream::FuturesUnordered};

/// `DnsCheckOutcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
	Match,
	Mismatch,
	LookupFailed,
}

/// `classifyDnsError` on a lookup that gave no answer: NXDOMAIN / NODATA are
/// "the record isn't there", anything else "we don't know".
fn empty_outcome<T>(lookup: &Lookup<T>) -> Outcome {
	if lookup.failed() {
		Outcome::LookupFailed
	} else {
		Outcome::Mismatch
	}
}

/// `combineOutcomes`: match wins; lookup_failed only when every source
/// failed to answer.
pub fn combine_outcomes(outcomes: &[Outcome]) -> Outcome {
	if outcomes.contains(&Outcome::Match) {
		Outcome::Match
	} else if !outcomes.is_empty() && outcomes.iter().all(|o| *o == Outcome::LookupFailed) {
		Outcome::LookupFailed
	} else {
		Outcome::Mismatch
	}
}

type Run<'a> = Pin<Box<dyn Future<Output = Outcome> + Send + 'a>>;

/// `firstMatch`: resolves on the first `Match`, else combines all outcomes.
pub async fn first_match(runs: Vec<Run<'_>>) -> Outcome {
	let mut pending: FuturesUnordered<_> = runs.into_iter().collect();
	let mut outcomes = Vec::new();
	while let Some(outcome) = pending.next().await {
		if outcome == Outcome::Match {
			return Outcome::Match;
		}
		outcomes.push(outcome);
	}
	combine_outcomes(&outcomes)
}

// ── Pure matchers ────────────────────────────────────────────────────────

fn is_spf(record: &str) -> bool {
	record.trim().to_lowercase().starts_with("v=spf1")
}

/// `countSpfRecords`.
pub fn count_spf_records(flattened: &[String]) -> usize {
	flattened.iter().filter(|r| is_spf(r)).count()
}

/// `duplicateSpfReason`.
pub fn duplicate_spf_reason(count: usize) -> String {
	format!(
		"Your domain publishes {count} SPF records, but only one SPF record is allowed. Merge them into a single TXT record at your DNS provider, wait for propagation, then retry verification."
	)
}

fn collapse_whitespace(s: &str) -> String {
	s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `spfRecordMatches`: exactly one `v=spf1` record (RFC 7208 §3.1), which
/// contains every `include:` of the expected value. An `include:` of `name`
/// itself is skipped: the host domain's own record is what that include
/// resolves to, so it publishes its IPs directly and a self-include would loop.
pub fn spf_record_matches(flattened: &[String], expected: &str, name: &str) -> bool {
	let own = format!("include:{}", name.trim_end_matches('.'));
	let required: Vec<&str> = expected
		.split_whitespace()
		.filter(|part| part.starts_with("include:"))
		.filter(|part| !part.trim_end_matches('.').eq_ignore_ascii_case(&own))
		.collect();
	let spf: Vec<&String> = flattened.iter().filter(|r| is_spf(r)).collect();
	if spf.len() != 1 {
		return false;
	}
	let normalized = collapse_whitespace(spf[0].trim());
	required.iter().all(|inc| normalized.contains(inc))
}

/// `/p=([^;]+)/`: the first `p=` followed by at least one non-`;`
/// character, its value trimmed.
fn public_key(record: &str) -> Option<&str> {
	let mut from = 0;
	while let Some(found) = record[from..].find("p=") {
		let start = from + found + 2;
		let rest = &record[start..];
		let value = &rest[..rest.find(';').unwrap_or(rest.len())];
		if !value.is_empty() {
			return Some(value.trim());
		}
		from = start;
	}
	None
}

/// `dkimRecordMatches`: same public key; without an expected `p=`, the
/// trimmed expected value must appear in the record.
pub fn dkim_record_matches(combined: &str, expected: &str) -> bool {
	match public_key(expected) {
		None => combined.contains(expected.trim()),
		Some(key) => public_key(combined).is_some_and(|actual| actual == key),
	}
}

/// `dmarcRecordMatches`: every expected tag is present, by value or by name.
pub fn dmarc_record_matches(combined: &str, expected: &str) -> bool {
	let record = collapse_whitespace(combined);
	let value = collapse_whitespace(expected);
	let actual: Vec<String> = record.split(';').map(|t| t.trim().to_lowercase()).collect();
	value.split(';').map(str::trim).all(|tag| {
		if tag.is_empty() {
			return true;
		}
		let tag = tag.to_lowercase();
		let name = tag.split('=').next().unwrap_or_default();
		let prefix = format!("{name}=");
		actual.iter().any(|a| *a == tag || a.starts_with(&prefix))
	})
}

/// `normalizeMxLookupName`: apex may be stored as `@` or `@.example.com`.
pub fn normalize_mx_lookup_name(name: &str) -> String {
	let trimmed = name.trim();
	let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
	if let Some(rest) = trimmed.strip_prefix("@.") {
		return rest.to_string();
	}
	trimmed.to_string()
}

fn strip_dot_lower(s: &str) -> String {
	let lower = s.to_lowercase();
	lower.strip_suffix('.').map(str::to_string).unwrap_or(lower)
}

/// `mxRecordMatches`.
pub fn mx_record_matches(records: &[MxRecord], expected: &str, priority: i32) -> bool {
	let expected = strip_dot_lower(expected);
	records
		.iter()
		.any(|mx| strip_dot_lower(&mx.exchange) == expected && i32::from(mx.priority) == priority)
}

/// `ownershipRecordMatches`: some TXT record, its strings joined, equals
/// the token.
pub fn ownership_record_matches(records: &[Vec<String>], expected: &str) -> bool {
	let expected = expected.trim();
	records
		.iter()
		.any(|chunks| chunks.concat().trim() == expected)
}

/// `isLocal`: development names that always verify. Never in production.
pub fn is_local(name: &str, production: bool) -> bool {
	if production {
		return false;
	}
	let clean = name.to_lowercase();
	clean.ends_with(".local")
		|| clean.contains("local.reloop.sh")
		|| clean.contains(".local.")
		|| clean == "local"
}

// ── Resolvers ────────────────────────────────────────────────────────────

const ZONE_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_ZONE_SERVERS: usize = 4;
/// Nameserver names resolved per zone.
const MAX_NS_HOSTS: usize = 8;
/// At most this many zones are remembered (each holds a resolver).
const MAX_CACHED_ZONES: usize = 1024;

/// Recursive and authoritative resolvers for the checks.
pub struct DnsVerifier {
	/// `DNS_RESOLVERS` (default 8.8.8.8, 8.8.4.4): TXT/MX/CNAME, 5 s.
	public: DnsResolver,
	/// Same servers, 2.5 s, for the CNAME address fallback.
	addresses: DnsResolver,
	/// zone → its nameservers' resolver, for 5 minutes.
	zones: Mutex<HashMap<String, (Instant, DnsResolver)>>,
	/// `NODE_ENV` is production (no `isLocal` shortcut).
	production: bool,
}

impl DnsVerifier {
	pub fn from_env(production: bool) -> Self {
		let servers = parse_resolvers(
			std::env::var("DNS_RESOLVERS").ok().as_deref(),
			DEFAULT_DNS_RESOLVERS,
		);
		let public = DnsResolver::with_servers(&servers, ResolverSettings::default());
		Self {
			addresses: public.with_deadline(Duration::from_millis(2_500)),
			public,
			zones: Mutex::new(HashMap::new()),
			production,
		}
	}

	pub fn is_local(&self, name: &str) -> bool {
		is_local(name, self.production)
	}

	/// A resolver for `name`'s zone nameservers (`authoritativeResolver`);
	/// `None` when no zone with reachable public nameservers was found.
	async fn authoritative(&self, name: &str) -> Option<DnsResolver> {
		for zone in candidate_zones(name) {
			if let Some(resolver) = self.cached_zone(&zone) {
				return Some(resolver);
			}
			let hosts = self.public.ns(&zone).await.records();
			if hosts.is_empty() {
				continue;
			}
			// A zone can list any number of nameservers; a few are enough.
			let lookups = hosts
				.iter()
				.take(MAX_NS_HOSTS)
				.map(|host| self.public.a(host));
			let mut servers: Vec<IpAddr> = Vec::new();
			for ips in futures_util::future::join_all(lookups).await {
				for ip in ips.records() {
					let ip = IpAddr::V4(ip);
					if !servers.contains(&ip) {
						servers.push(ip);
					}
				}
			}
			servers.truncate(MAX_ZONE_SERVERS);
			if servers.is_empty() {
				continue;
			}
			let resolver = DnsResolver::with_servers(
				&servers,
				ResolverSettings {
					timeout: Duration::from_secs(2),
					attempts: 1,
					deadline: Duration::from_secs(5),
					// Live zone answers: nothing cached between checks.
					cache_size: 0,
					..ResolverSettings::default()
				},
			);
			self.remember_zone(zone, resolver.clone());
			return Some(resolver);
		}
		None
	}

	fn cached_zone(&self, zone: &str) -> Option<DnsResolver> {
		let zones = self.zones.lock().ok()?;
		zones
			.get(zone)
			.filter(|(expires, _)| *expires > Instant::now())
			.map(|(_, resolver)| resolver.clone())
	}

	fn remember_zone(&self, zone: String, resolver: DnsResolver) {
		let Ok(mut zones) = self.zones.lock() else {
			return;
		};
		let now = Instant::now();
		if zones.len() >= MAX_CACHED_ZONES {
			zones.retain(|_, (expires, _)| *expires > now);
			if zones.len() >= MAX_CACHED_ZONES {
				zones.clear();
			}
		}
		zones.insert(zone, (now + ZONE_CACHE_TTL, resolver));
	}

	/// TXT from both sources, each judged by `judge`.
	async fn txt_check(
		&self,
		name: &str,
		judge: impl Fn(&[Vec<String>]) -> bool + Sync,
	) -> Outcome {
		let judge = &judge;
		let authoritative: Run<'_> = Box::pin(authoritative_deadline(async move {
			match self.authoritative(name).await {
				Some(resolver) => judge_txt(resolver.txt_chunks(name).await, judge),
				// `ENOAUTH`: not a "missing record" code.
				None => Outcome::LookupFailed,
			}
		}));
		let public: Run<'_> =
			Box::pin(async move { judge_txt(self.public.txt_chunks(name).await, judge) });
		first_match(vec![authoritative, public]).await
	}

	pub async fn check_spf(&self, name: &str, value: &str) -> Outcome {
		if self.is_local(name) {
			return Outcome::Match;
		}
		self.txt_check(name, |records| {
			spf_record_matches(&records.concat(), value, name)
		})
		.await
	}

	pub async fn check_dkim(&self, name: &str, value: &str) -> Outcome {
		if self.is_local(name) {
			return Outcome::Match;
		}
		self.txt_check(name, |records| {
			dkim_record_matches(&records.concat().concat(), value)
		})
		.await
	}

	pub async fn check_dmarc(&self, name: &str, value: &str) -> Outcome {
		if self.is_local(name) {
			return Outcome::Match;
		}
		self.txt_check(name, |records| {
			dmarc_record_matches(&records.concat().concat(), value)
		})
		.await
	}

	pub async fn check_ownership(&self, name: &str, value: &str) -> Outcome {
		if self.is_local(name) {
			return Outcome::Match;
		}
		self.txt_check(name, |records| ownership_record_matches(records, value))
			.await
	}

	pub async fn check_mx(&self, name: &str, value: &str, priority: i32) -> Outcome {
		let lookup_name = normalize_mx_lookup_name(name);
		if lookup_name.is_empty() || lookup_name == "@" {
			tracing::warn!("invalid MX lookup name");
			return Outcome::Mismatch;
		}
		if self.is_local(&lookup_name) {
			return Outcome::Match;
		}
		let lookup_name = lookup_name.as_str();
		let judge = |lookup: Lookup<MxRecord>| match lookup {
			Lookup::Answer(records) => {
				if mx_record_matches(&records, value, priority) {
					Outcome::Match
				} else {
					Outcome::Mismatch
				}
			}
			other => empty_outcome(&other),
		};
		let authoritative: Run<'_> = Box::pin(authoritative_deadline(async move {
			match self.authoritative(lookup_name).await {
				Some(resolver) => judge(resolver.mx(lookup_name).await),
				None => Outcome::LookupFailed,
			}
		}));
		let public: Run<'_> = Box::pin(async move { judge(self.public.mx(lookup_name).await) });
		first_match(vec![authoritative, public]).await
	}

	pub async fn check_cname(&self, name: &str, value: &str) -> Outcome {
		if self.is_local(name) {
			return Outcome::Match;
		}
		let authoritative: Run<'_> = Box::pin(async move {
			// The deadline covers the CNAME source only (TS wraps the
			// lookup, not the address fallback).
			let resolver = tokio::time::timeout(AUTHORITATIVE_DEADLINE, self.authoritative(name))
				.await
				.ok()
				.flatten();
			// Without nameservers the chain counts as a failed lookup and
			// the address fallback still applies.
			self.check_cname_with(name, value, resolver.as_ref()).await
		});
		let public: Run<'_> =
			Box::pin(async move { self.check_cname_with(name, value, Some(&self.public)).await });
		first_match(vec![authoritative, public]).await
	}

	/// `checkCnameWith`: follow the CNAME chain looking for `value`; else
	/// both names sharing an address counts (CNAME flattening at the apex).
	async fn check_cname_with(
		&self,
		name: &str,
		value: &str,
		resolver: Option<&DnsResolver>,
	) -> Outcome {
		let expected = strip_dot_lower(value);
		let clean = strip_dot_lower(name);

		let mut direct_failed = resolver.is_none();
		let mut current = clean.clone();
		let mut visited: Vec<String> = Vec::new();
		// Bounded: a chain longer than this is not worth following.
		for _ in 0..resolver.map_or(0, |_| 16) {
			let Some(resolver) = resolver else { break };
			let current_clean = strip_dot_lower(&current);
			if visited.contains(&current_clean) {
				break;
			}
			visited.push(current_clean.clone());
			let records = match resolver.cname(&current_clean).await {
				Lookup::Answer(records) => records,
				other => {
					direct_failed = other.failed();
					break;
				}
			};
			let mut next = None;
			for cname in &records {
				if strip_dot_lower(cname) == expected {
					return Outcome::Match;
				}
				next = Some(cname.clone());
			}
			match next {
				Some(next) => current = next,
				None => break,
			}
		}

		let (name_ips, value_ips) =
			futures_util::join!(self.addresses_of(&clean), self.addresses_of(&expected));
		if !name_ips.is_empty()
			&& !value_ips.is_empty()
			&& name_ips.iter().any(|ip| value_ips.contains(ip))
		{
			return Outcome::Match;
		}
		let address_failed = name_ips.is_empty() && value_ips.is_empty();
		if direct_failed && address_failed {
			Outcome::LookupFailed
		} else {
			Outcome::Mismatch
		}
	}

	/// `defaultAddresses`: public A and AAAA, failures as empty.
	async fn addresses_of(&self, name: &str) -> Vec<IpAddr> {
		let (v4, v6) = futures_util::join!(self.addresses.a(name), self.addresses.aaaa(name));
		v4.records()
			.into_iter()
			.map(IpAddr::V4)
			.chain(v6.records().into_iter().map(IpAddr::V6))
			.collect()
	}

	/// Live TXT at `name` from the public resolvers, flattened (for the
	/// duplicate-SPF reason). `None` when the lookup failed.
	pub async fn public_txt_flat(&self, name: &str) -> Option<Vec<String>> {
		match self.public.txt_chunks(name).await {
			Lookup::Answer(records) => Some(records.concat()),
			Lookup::NoData | Lookup::NxDomain => Some(Vec::new()),
			Lookup::Failed(_) => None,
		}
	}
}

/// Budget for one authoritative check, nameserver discovery included
/// (TS `withTimeout(…Authoritative(name), 5_000)`).
const AUTHORITATIVE_DEADLINE: Duration = Duration::from_secs(5);

async fn authoritative_deadline(run: impl Future<Output = Outcome>) -> Outcome {
	tokio::time::timeout(AUTHORITATIVE_DEADLINE, run)
		.await
		.unwrap_or(Outcome::LookupFailed)
}

fn judge_txt(
	lookup: Lookup<Vec<String>>,
	judge: &(impl Fn(&[Vec<String>]) -> bool + Sync),
) -> Outcome {
	match lookup {
		Lookup::Answer(records) => {
			if judge(&records) {
				Outcome::Match
			} else {
				Outcome::Mismatch
			}
		}
		other => empty_outcome(&other),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn s(v: &[&str]) -> Vec<String> {
		v.iter().map(|x| x.to_string()).collect()
	}

	#[test]
	fn spf_needs_exactly_one_record_with_every_include() {
		let expected = "v=spf1 include:_spf.reloop.sh ~all";
		assert!(spf_record_matches(
			&s(&["v=spf1   include:_spf.reloop.sh include:x.com ~all"]),
			expected,
			"example.com"
		));
		assert!(!spf_record_matches(
			&s(&["v=spf1 include:x.com ~all"]),
			expected,
			"example.com"
		));
		assert!(!spf_record_matches(
			&s(&[
				"v=spf1 include:_spf.reloop.sh ~all",
				"V=SPF1 include:other ~all"
			]),
			expected,
			"example.com"
		));
		assert!(!spf_record_matches(
			&s(&["google-site-verification=x"]),
			expected,
			"example.com"
		));
		assert_eq!(count_spf_records(&s(&[" v=spf1 a", "V=spf1 b", "txt"])), 2);
		assert!(duplicate_spf_reason(2).starts_with("Your domain publishes 2 SPF records"));
	}

	#[test]
	fn spf_skips_a_self_include_on_the_host_domain() {
		let expected = "v=spf1 include:reloop.sh -all";
		let own = s(&["v=spf1 ip4:46.62.131.111 ip4:65.109.252.254 ~all"]);
		assert!(spf_record_matches(&own, expected, "reloop.sh"));
		assert!(spf_record_matches(&own, expected, "Reloop.sh."));
		// Customer domains still have to include the host domain.
		assert!(!spf_record_matches(&own, expected, "example.com"));
		assert!(spf_record_matches(
			&s(&["v=spf1 include:reloop.sh -all"]),
			expected,
			"example.com"
		));
		// The single-record rule still applies to the host domain.
		assert!(!spf_record_matches(
			&s(&["v=spf1 ip4:1.2.3.4 ~all", "v=spf1 a ~all"]),
			expected,
			"reloop.sh"
		));
	}

	#[test]
	fn dkim_compares_public_keys() {
		assert!(dkim_record_matches(
			"v=DKIM1; k=rsa; p=ABC ",
			"v=DKIM1; k=rsa; p=ABC"
		));
		assert!(!dkim_record_matches(
			"v=DKIM1; k=rsa; p=ABD",
			"v=DKIM1; k=rsa; p=ABC"
		));
		assert!(!dkim_record_matches("v=DKIM1; k=rsa", "v=DKIM1; p=ABC"));
		assert!(dkim_record_matches(
			"xx v=DKIM1; k=rsa yy",
			" v=DKIM1; k=rsa "
		));
		// `p=` alone has no key (`[^;]+` needs one char).
		assert!(dkim_record_matches("v=DKIM1; p=", "v=DKIM1; p="));
	}

	#[test]
	fn dmarc_tags_match_by_value_or_name() {
		let expected = "v=DMARC1; p=none; rua=mailto:d@reloop.sh";
		assert!(dmarc_record_matches(
			"v=DMARC1;  p=reject; rua=mailto:me@x.com",
			expected
		));
		assert!(!dmarc_record_matches("v=DMARC1; p=none", expected));
		assert!(dmarc_record_matches("V=dmarc1; P=NONE; RUA=x", expected));
	}

	#[test]
	fn mx_names_and_matching() {
		assert_eq!(normalize_mx_lookup_name("@.example.com"), "example.com");
		assert_eq!(
			normalize_mx_lookup_name("send.example.com"),
			"send.example.com"
		);
		assert_eq!(normalize_mx_lookup_name("example.com."), "example.com");
		assert_eq!(normalize_mx_lookup_name("@"), "@");
		let records = [MxRecord {
			exchange: "MX.Reloop.sh.".into(),
			priority: 10,
		}];
		assert!(mx_record_matches(&records, "mx.reloop.sh", 10));
		assert!(!mx_record_matches(&records, "mx.reloop.sh", 20));
		assert!(!mx_record_matches(&records, "other.sh", 10));
	}

	#[test]
	fn ownership_joins_strings_per_record() {
		let records = vec![s(&["reloop-verification=", "abc"]), s(&["other"])];
		assert!(ownership_record_matches(
			&records,
			" reloop-verification=abc "
		));
		assert!(!ownership_record_matches(
			&records,
			"reloop-verification=ab"
		));
	}

	#[test]
	fn local_names_only_outside_production() {
		for name in ["x.local", "a.local.reloop.sh", "a.local.b", "local"] {
			assert!(is_local(name, false), "{name}");
			assert!(!is_local(name, true), "{name}");
		}
		assert!(!is_local("example.com", false));
	}

	#[tokio::test]
	async fn first_match_wins_and_failures_combine() {
		let ready = |o: Outcome| -> Run<'static> { Box::pin(async move { o }) };
		let slow = |o: Outcome| -> Run<'static> {
			Box::pin(async move {
				tokio::time::sleep(Duration::from_secs(30)).await;
				o
			})
		};
		// A match returns without waiting for the slow source.
		let started = Instant::now();
		assert_eq!(
			first_match(vec![slow(Outcome::Mismatch), ready(Outcome::Match)]).await,
			Outcome::Match
		);
		assert!(started.elapsed() < Duration::from_secs(5));
		assert_eq!(
			first_match(vec![
				ready(Outcome::LookupFailed),
				ready(Outcome::LookupFailed)
			])
			.await,
			Outcome::LookupFailed
		);
		assert_eq!(
			first_match(vec![ready(Outcome::LookupFailed), ready(Outcome::Mismatch)]).await,
			Outcome::Mismatch
		);
	}
}
