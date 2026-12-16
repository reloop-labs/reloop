//! Reputation of the sites a message links to: Spamhaus DBL over DNS and,
//! when `GOOGLE_SAFE_BROWSING_KEY` is set, Google Safe Browsing v4
//! `threatMatches:find`. Both fail open: a timeout, refusal or error means
//! "no listing", never a blocked send.
//!
//! - DBL: one `A` query per site (`<site>.dbl.spamhaus.org`, or the DQS
//!   zone when `SPAMHAUS_DQS_KEY` is set), through `DNSBL_RESOLVERS` or the
//!   system resolver (Spamhaus refuses public resolvers), 1 s per query.
//!   Answers are cached in-process for 10 minutes, failures and refusals
//!   for 1 minute. Phish (127.0.1.4), malware (.5) and botnet (.6)
//!   listings are `strong`; spam (.2) listings are `listed` (the send is
//!   blocked, but a spam listing covers many low-grade domains, so it never
//!   restricts an account by itself); the "abused legit" codes (.102-.106)
//!   are `weak`.
//! - Safe Browsing: one request for up to 50 URLs, 1.5 s timeout, results
//!   cached per URL for 10 minutes. URLs are sent as `scheme://host/path`
//!   (no query, fragment or credentials: they carry customers' tokens).
//!   `MALWARE` and `SOCIAL_ENGINEERING` matches are `strong`, other threat
//!   types `listed`. Google's Lookup API terms limit it to non-commercial
//!   use: production needs Web Risk or an agreement with Google, and the
//!   URLs it receives make Google a subprocessor.
//! - A source that times out or errors is skipped for a short while
//!   (circuit breaker: DBL 30 s, Safe Browsing 60 s), so an outage costs
//!   one slow message, not every message.
//!
//! "Strong" here means the listing itself is about phishing or malware.
//! Whether it restricts the account is decided with the message's own
//! signals ([`crate::spam_check`]): a listed link alone may be user
//! content the customer's app echoes back.
//!
//! `LINK_REPUTATION_DISABLED=true` turns both off. The DQS and Safe
//! Browsing keys are part of query names and request URLs: never log them.

use std::{
	collections::HashMap,
	future::Future,
	net::Ipv4Addr,
	sync::{Arc, LazyLock, Mutex},
	time::{Duration, Instant},
};

use reloop_dns::{DnsResolver, Lookup};
use serde_json::{Value, json};

/// How long a DBL or Safe Browsing answer is reused.
const CACHE_TTL: Duration = Duration::from_secs(600);
/// How long a failed or refused DBL lookup is remembered as "no listing".
const FAILURE_TTL: Duration = Duration::from_secs(60);
/// How long DBL is skipped after a message's lookups ran out of time.
const DBL_BREAKER: Duration = Duration::from_secs(30);
/// How long Safe Browsing is skipped after an error or timeout.
const SAFE_BROWSING_BREAKER: Duration = Duration::from_secs(60);
/// DBL answers kept before expired ones are dropped (keys are domains).
const DBL_CACHE_MAX: usize = 20_000;
/// Safe Browsing answers kept (keys are URLs of up to 2,000 characters).
const SAFE_BROWSING_CACHE_MAX: usize = 5_000;
/// Per DBL query, including waiting for a resolver slot.
const DBL_DEADLINE: Duration = Duration::from_millis(1000);
/// All DBL queries for one message.
const DBL_TOTAL: Duration = Duration::from_millis(1200);
const SAFE_BROWSING_TIMEOUT: Duration = Duration::from_millis(1500);
const SAFE_BROWSING_URL: &str = "https://safebrowsing.googleapis.com/v4/threatMatches:find";
/// Sites and URLs checked per message.
const MAX_CHECKED: usize = 50;

/// A Spamhaus DBL listing code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DblListing {
	Spam,
	Phish,
	Malware,
	Botnet,
	AbusedSpam,
	AbusedRedirector,
	AbusedPhish,
	AbusedMalware,
	AbusedBotnet,
}

impl DblListing {
	pub fn code(self) -> &'static str {
		match self {
			Self::Spam => "spam",
			Self::Phish => "phish",
			Self::Malware => "malware",
			Self::Botnet => "botnet",
			Self::AbusedSpam => "abused_spam",
			Self::AbusedRedirector => "abused_redirector",
			Self::AbusedPhish => "abused_phish",
			Self::AbusedMalware => "abused_malware",
			Self::AbusedBotnet => "abused_botnet",
		}
	}

	/// The domain itself is listed for phishing, malware or botnets.
	pub fn is_strong(self) -> bool {
		matches!(self, Self::Phish | Self::Malware | Self::Botnet)
	}

	/// The domain itself is listed, only for spam.
	pub fn is_listed(self) -> bool {
		self == Self::Spam
	}
}

/// DBL return codes → listings. `None` for RFC 5782 error codes (refused
/// resolver, bad query), which mean "unknown", not "clean".
pub fn classify_dbl_answer(addresses: &[Ipv4Addr]) -> Option<Vec<DblListing>> {
	let mut listings = Vec::new();
	for ip in addresses {
		let listing = match ip.octets() {
			[127, 0, 1, 2] => DblListing::Spam,
			[127, 0, 1, 4] => DblListing::Phish,
			[127, 0, 1, 5] => DblListing::Malware,
			[127, 0, 1, 6] => DblListing::Botnet,
			[127, 0, 1, 102] => DblListing::AbusedSpam,
			[127, 0, 1, 103] => DblListing::AbusedRedirector,
			[127, 0, 1, 104] => DblListing::AbusedPhish,
			[127, 0, 1, 105] => DblListing::AbusedMalware,
			[127, 0, 1, 106] => DblListing::AbusedBotnet,
			[127, 255, 255, _] | [127, 0, 1, 255] => return None,
			_ => continue,
		};
		if !listings.contains(&listing) {
			listings.push(listing);
		}
	}
	Some(listings)
}

/// `dblZone`: the DQS zone when a key is set.
pub fn dbl_zone(dqs_key: Option<&str>) -> String {
	match dqs_key.map(str::trim).filter(|k| !k.is_empty()) {
		Some(key) => format!("{key}.dbl.dq.spamhaus.net"),
		None => "dbl.spamhaus.org".to_string(),
	}
}

/// A plain ASCII DNS name we are willing to put in a DBL query.
fn queryable(site: &str) -> bool {
	site.contains('.')
		&& site.len() <= 253
		&& site
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
		&& !site.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// A small in-process TTL cache.
struct TtlCache<V> {
	/// `(expires, value)`.
	entries: Mutex<HashMap<String, (Instant, V)>>,
	max: usize,
}

impl<V: Clone> TtlCache<V> {
	fn new(max: usize) -> Self {
		Self {
			entries: Mutex::new(HashMap::new()),
			max,
		}
	}

	fn get(&self, key: &str) -> Option<V> {
		let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
		entries
			.get(key)
			.filter(|(expires, _)| Instant::now() < *expires)
			.map(|(_, v)| v.clone())
	}

	fn insert(&self, key: String, value: V) {
		self.insert_for(key, value, CACHE_TTL);
	}

	fn insert_for(&self, key: String, value: V, ttl: Duration) {
		let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
		if entries.len() >= self.max {
			let now = Instant::now();
			entries.retain(|_, (expires, _)| now < *expires);
			if entries.len() >= self.max {
				entries.clear();
			}
		}
		entries.insert(key, (Instant::now() + ttl, value));
	}
}

/// Skips a source for a while after it failed.
#[derive(Default)]
struct Breaker {
	open_until: Mutex<Option<Instant>>,
}

impl Breaker {
	fn is_open(&self) -> bool {
		let open_until = self.open_until.lock().unwrap_or_else(|e| e.into_inner());
		open_until.is_some_and(|until| Instant::now() < until)
	}

	fn trip(&self, for_: Duration) {
		*self.open_until.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + for_);
	}
}

/// What the reputation checks found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkVerdict {
	/// `dbl_link:<site>:<code>`, `safe_browsing:<host>:<threat>`.
	pub evidence: Vec<String>,
	/// A DBL phish/malware/botnet listing or a Safe Browsing `MALWARE` /
	/// `SOCIAL_ENGINEERING` match.
	pub strong: bool,
	/// A DBL spam listing or another Safe Browsing threat type (blocks the
	/// send, never restricts by itself).
	pub listed: bool,
	/// Only "abused legit" DBL listings.
	pub weak: bool,
	/// `phish:dbl_link`, `phish:safe_browsing`, `phish:dbl_abused_link`.
	pub reasons: Vec<String>,
}

struct Dbl {
	resolver: DnsResolver,
	zone: String,
}

struct SafeBrowsing {
	key: String,
	endpoint: String,
}

/// Link reputation sources plus their caches. Build one per process
/// ([`LinkReputation::global`]); tests build their own.
pub struct LinkReputation {
	dbl: Option<Dbl>,
	safe_browsing: Option<SafeBrowsing>,
	dbl_cache: Arc<TtlCache<Vec<DblListing>>>,
	safe_browsing_cache: Arc<TtlCache<Option<String>>>,
	dbl_breaker: Breaker,
	safe_browsing_breaker: Breaker,
}

static GLOBAL: LazyLock<LinkReputation> = LazyLock::new(LinkReputation::from_env);

impl LinkReputation {
	fn with_sources(dbl: Option<Dbl>, safe_browsing: Option<SafeBrowsing>) -> Self {
		Self {
			dbl,
			safe_browsing,
			dbl_cache: Arc::new(TtlCache::new(DBL_CACHE_MAX)),
			safe_browsing_cache: Arc::new(TtlCache::new(SAFE_BROWSING_CACHE_MAX)),
			dbl_breaker: Breaker::default(),
			safe_browsing_breaker: Breaker::default(),
		}
	}

	/// `DNSBL_RESOLVERS`, `SPAMHAUS_DQS_KEY`, `GOOGLE_SAFE_BROWSING_KEY`,
	/// `LINK_REPUTATION_DISABLED`.
	pub fn from_env() -> Self {
		if std::env::var("LINK_REPUTATION_DISABLED").as_deref() == Ok("true") {
			return Self::disabled();
		}
		let dbl = Dbl {
			resolver: DnsResolver::dnsbl(std::env::var("DNSBL_RESOLVERS").ok().as_deref())
				.with_deadline(DBL_DEADLINE),
			zone: dbl_zone(std::env::var("SPAMHAUS_DQS_KEY").ok().as_deref()),
		};
		let safe_browsing = std::env::var("GOOGLE_SAFE_BROWSING_KEY")
			.ok()
			.map(|k| k.trim().to_string())
			.filter(|k| !k.is_empty())
			.map(|key| SafeBrowsing {
				key,
				endpoint: SAFE_BROWSING_URL.to_string(),
			});
		Self::with_sources(Some(dbl), safe_browsing)
	}

	/// No lookups at all.
	pub fn disabled() -> Self {
		Self::with_sources(None, None)
	}

	/// Safe Browsing only, against `endpoint` (tests).
	pub fn safe_browsing_only(key: &str, endpoint: &str) -> Self {
		Self::with_sources(
			None,
			Some(SafeBrowsing {
				key: key.to_string(),
				endpoint: endpoint.to_string(),
			}),
		)
	}

	/// The process-wide instance, built from env on first use.
	pub fn global() -> &'static LinkReputation {
		&GLOBAL
	}

	/// Checks `sites` (registrable domains) on the DBL and `urls` on Safe
	/// Browsing (redacted to `scheme://host/path` first), concurrently.
	/// Never fails.
	pub async fn check(
		&self,
		client: &reqwest::Client,
		sites: &[String],
		urls: &[String],
	) -> LinkVerdict {
		let dbl = async {
			match &self.dbl {
				Some(dbl) if !sites.is_empty() && !self.dbl_breaker.is_open() => {
					let lookup = |name: String| {
						let resolver = dbl.resolver.clone();
						async move { resolver.a_unfiltered(&name).await }
					};
					match tokio::time::timeout(
						DBL_TOTAL,
						check_dbl_with(&self.dbl_cache, &dbl.zone, sites, lookup),
					)
					.await
					{
						Ok(hits) => hits,
						Err(_) => {
							tracing::warn!("DBL link lookups timed out; skipping DBL for 30s");
							self.dbl_breaker.trip(DBL_BREAKER);
							Vec::new()
						}
					}
				}
				_ => Vec::new(),
			}
		};
		let safe_browsing = async {
			match &self.safe_browsing {
				Some(sb) if !urls.is_empty() && !self.safe_browsing_breaker.is_open() => {
					check_safe_browsing(
						client,
						sb,
						&self.safe_browsing_cache,
						&self.safe_browsing_breaker,
						urls,
					)
					.await
				}
				_ => Vec::new(),
			}
		};
		let (dbl_hits, sb_hits) = tokio::join!(dbl, safe_browsing);
		verdict(&dbl_hits, &sb_hits)
	}
}

/// Safe Browsing threat types that are about phishing or malware.
fn is_strong_threat(threat: &str) -> bool {
	matches!(
		threat.to_ascii_uppercase().as_str(),
		"MALWARE" | "SOCIAL_ENGINEERING"
	)
}

/// Turns hits into evidence and reasons.
fn verdict(dbl_hits: &[(String, Vec<DblListing>)], sb_hits: &[(String, String)]) -> LinkVerdict {
	let mut out = LinkVerdict::default();
	let mut listed_dbl = false;
	let mut abused = false;
	for (site, listings) in dbl_hits {
		for listing in listings {
			out.evidence
				.push(format!("dbl_link:{site}:{}", listing.code()));
			if listing.is_strong() {
				out.strong = true;
				listed_dbl = true;
			} else if listing.is_listed() {
				out.listed = true;
				listed_dbl = true;
			} else {
				abused = true;
			}
		}
	}
	for (host, threat) in sb_hits {
		out.evidence.push(format!(
			"safe_browsing:{host}:{}",
			threat.to_ascii_lowercase()
		));
		if is_strong_threat(threat) {
			out.strong = true;
		} else {
			out.listed = true;
		}
	}
	if listed_dbl {
		out.reasons.push("phish:dbl_link".to_string());
	} else if abused {
		out.reasons.push("phish:dbl_abused_link".to_string());
	}
	if !sb_hits.is_empty() {
		out.reasons.push("phish:safe_browsing".to_string());
	}
	out.weak = abused && !out.strong && !out.listed;
	out
}

/// The DBL listings of each site (cached), with `lookup` doing the `A`
/// query. Failed or refused lookups count as "no listing" and are
/// remembered for [`FAILURE_TTL`], so an outage is not retried per message.
async fn check_dbl_with<F, Fut>(
	cache: &TtlCache<Vec<DblListing>>,
	zone: &str,
	sites: &[String],
	lookup: F,
) -> Vec<(String, Vec<DblListing>)>
where
	F: Fn(String) -> Fut,
	Fut: Future<Output = Lookup<Ipv4Addr>>,
{
	let mut seen = Vec::new();
	let mut cached = Vec::new();
	let mut pending = Vec::new();
	for site in sites.iter().map(|s| s.trim_end_matches('.').to_lowercase()) {
		if seen.contains(&site) || !queryable(&site) || seen.len() >= MAX_CHECKED {
			continue;
		}
		seen.push(site.clone());
		match cache.get(&site) {
			Some(listings) => cached.push((site, listings)),
			None => {
				let query = lookup(format!("{site}.{zone}"));
				pending.push(async move { (site, query.await) });
			}
		}
	}
	let answers = futures_util::future::join_all(pending).await;
	for (site, answer) in answers {
		let listings = match answer {
			Lookup::Answer(ips) => match classify_dbl_answer(&ips) {
				Some(listings) => listings,
				None => {
					cache.insert_for(site, Vec::new(), FAILURE_TTL);
					continue;
				}
			},
			Lookup::NoData | Lookup::NxDomain => Vec::new(),
			Lookup::Failed(_) => {
				cache.insert_for(site, Vec::new(), FAILURE_TTL);
				continue;
			}
		};
		cache.insert(site.clone(), listings.clone());
		cached.push((site, listings));
	}
	cached
		.into_iter()
		.filter(|(_, listings)| !listings.is_empty())
		.collect()
}

fn safe_browsing_body(urls: &[&String]) -> Value {
	json!({
		"client": { "clientId": "reloop", "clientVersion": "1.0" },
		"threatInfo": {
			"threatTypes": [
				"MALWARE",
				"SOCIAL_ENGINEERING",
				"UNWANTED_SOFTWARE",
				"POTENTIALLY_HARMFUL_APPLICATION"
			],
			"platformTypes": ["ANY_PLATFORM"],
			"threatEntryTypes": ["URL"],
			"threatEntries": urls.iter().map(|url| json!({ "url": url })).collect::<Vec<_>>(),
		}
	})
}

/// `(host, threatType)` per matching URL. URLs are redacted to
/// `scheme://host/path`; uncached ones go in one request. A failed request
/// is logged without its URL (it carries the key) and trips `breaker`.
async fn check_safe_browsing(
	client: &reqwest::Client,
	sb: &SafeBrowsing,
	cache: &TtlCache<Option<String>>,
	breaker: &Breaker,
	urls: &[String],
) -> Vec<(String, String)> {
	let mut redacted: Vec<String> = Vec::new();
	for url in urls {
		if redacted.len() >= MAX_CHECKED {
			break;
		}
		if let Some(url) = crate::phishing::redact_url(url)
			&& !redacted.contains(&url)
		{
			redacted.push(url);
		}
	}
	let mut threats: Vec<(String, Option<String>)> = Vec::new();
	let mut uncached: Vec<&String> = Vec::new();
	for url in &redacted {
		match cache.get(url) {
			Some(threat) => threats.push((url.clone(), threat)),
			None => uncached.push(url),
		}
	}
	if !uncached.is_empty() {
		let response = client
			.post(&sb.endpoint)
			.query(&[("key", sb.key.as_str())])
			.json(&safe_browsing_body(&uncached))
			.timeout(SAFE_BROWSING_TIMEOUT)
			.send()
			.await;
		match response {
			Ok(response) if response.status().is_success() => {
				match response.json::<Value>().await {
					Ok(data) => {
						let matches = parse_safe_browsing(&data);
						for url in uncached {
							let threat = matches
								.iter()
								.find(|(u, _)| u == url)
								.map(|(_, t)| t.clone());
							cache.insert(url.clone(), threat.clone());
							threats.push((url.clone(), threat));
						}
					}
					Err(error) => {
						tracing::warn!(error = %error.without_url(), "Safe Browsing reply unreadable");
						breaker.trip(SAFE_BROWSING_BREAKER);
					}
				}
			}
			Ok(response) => {
				tracing::warn!(status = %response.status(), "Safe Browsing lookup failed");
				breaker.trip(SAFE_BROWSING_BREAKER);
			}
			Err(error) => {
				tracing::warn!(error = %error.without_url(), "Safe Browsing lookup failed");
				breaker.trip(SAFE_BROWSING_BREAKER);
			}
		}
	}
	threats
		.into_iter()
		.filter_map(|(url, threat)| {
			let threat = threat?;
			let host = crate::phishing::url_host(&url).unwrap_or(url);
			Some((host, threat))
		})
		.collect()
}

/// `matches[].{threat.url, threatType}`.
fn parse_safe_browsing(data: &Value) -> Vec<(String, String)> {
	data.get("matches")
		.and_then(Value::as_array)
		.map(|matches| {
			matches
				.iter()
				.filter_map(|m| {
					let url = m.get("threat")?.get("url")?.as_str()?;
					let threat = m.get("threatType")?.as_str()?;
					Some((url.to_string(), threat.to_string()))
				})
				.collect()
		})
		.unwrap_or_default()
}

#[cfg(test)]
mod tests {
	use std::sync::atomic::{AtomicUsize, Ordering};

	use tokio::{
		io::{AsyncReadExt, AsyncWriteExt},
		net::TcpListener,
	};

	use super::*;

	fn ip(s: &str) -> Ipv4Addr {
		s.parse().unwrap()
	}

	#[test]
	fn classifies_dbl_codes() {
		assert_eq!(
			classify_dbl_answer(&[ip("127.0.1.4"), ip("127.0.1.2"), ip("127.0.1.4")]),
			Some(vec![DblListing::Phish, DblListing::Spam])
		);
		assert_eq!(
			classify_dbl_answer(&[ip("127.0.1.104")]),
			Some(vec![DblListing::AbusedPhish])
		);
		assert_eq!(classify_dbl_answer(&[ip("127.0.0.9")]), Some(vec![]));
		assert_eq!(classify_dbl_answer(&[ip("127.255.255.254")]), None);
		assert_eq!(classify_dbl_answer(&[ip("127.0.1.255")]), None);
		assert!(DblListing::Botnet.is_strong());
		assert!(!DblListing::AbusedMalware.is_strong());
		assert!(!DblListing::Spam.is_strong());
		assert!(DblListing::Spam.is_listed());
	}

	#[test]
	fn zone_and_query_names() {
		assert_eq!(dbl_zone(None), "dbl.spamhaus.org");
		assert_eq!(dbl_zone(Some("k1")), "k1.dbl.dq.spamhaus.net");
		assert!(queryable("evil.xyz"));
		assert!(queryable("xn--pypal-4ve.com"));
		assert!(!queryable("localhost"));
		assert!(!queryable("10.0.0.1"));
		assert!(!queryable("bad name.com"));
	}

	#[tokio::test]
	async fn dbl_listings_are_found_cached_and_fail_open() {
		let cache = TtlCache::new(DBL_CACHE_MAX);
		let calls = AtomicUsize::new(0);
		let lookup = |name: String| {
			calls.fetch_add(1, Ordering::SeqCst);
			async move {
				match name.as_str() {
					"phish.xyz.dbl.test" => Lookup::Answer(vec![ip("127.0.1.4")]),
					"refused.xyz.dbl.test" => Lookup::Answer(vec![ip("127.255.255.254")]),
					"abused.org.dbl.test" => Lookup::Answer(vec![ip("127.0.1.104")]),
					_ => Lookup::NxDomain,
				}
			}
		};
		let sites: Vec<String> = [
			"phish.xyz",
			"clean.com",
			"refused.xyz",
			"abused.org",
			"phish.xyz",
		]
		.iter()
		.map(|s| s.to_string())
		.collect();
		let hits = check_dbl_with(&cache, "dbl.test", &sites, &lookup).await;
		assert_eq!(
			hits,
			vec![
				("phish.xyz".to_string(), vec![DblListing::Phish]),
				("abused.org".to_string(), vec![DblListing::AbusedPhish]),
			]
		);
		assert_eq!(calls.load(Ordering::SeqCst), 4);
		// Second run: every answer comes from the cache, the refused one
		// too (as "no listing", for a minute).
		let again = check_dbl_with(&cache, "dbl.test", &sites, &lookup).await;
		assert_eq!(again.len(), 2);
		assert_eq!(calls.load(Ordering::SeqCst), 4);

		let v = verdict(&hits, &[]);
		assert!(v.strong);
		assert!(v.evidence.contains(&"dbl_link:phish.xyz:phish".to_string()));
		assert!(
			v.evidence
				.contains(&"dbl_link:abused.org:abused_phish".to_string())
		);
		assert_eq!(v.reasons, vec!["phish:dbl_link".to_string()]);

		let weak = verdict(&hits[1..], &[]);
		assert!(!weak.strong);
		assert!(weak.weak);
		assert_eq!(weak.reasons, vec!["phish:dbl_abused_link".to_string()]);
		assert_eq!(verdict(&[], &[]), LinkVerdict::default());
	}

	#[test]
	fn spam_listings_and_minor_threats_block_but_are_not_strong() {
		let spam = verdict(&[("spammy.biz".to_string(), vec![DblListing::Spam])], &[]);
		assert!(!spam.strong);
		assert!(spam.listed);
		assert!(!spam.weak);
		assert_eq!(spam.reasons, vec!["phish:dbl_link".to_string()]);
		assert_eq!(spam.evidence, vec!["dbl_link:spammy.biz:spam".to_string()]);

		let unwanted = verdict(
			&[],
			&[(
				"dl.example.net".to_string(),
				"UNWANTED_SOFTWARE".to_string(),
			)],
		);
		assert!(!unwanted.strong);
		assert!(unwanted.listed);
		let phishing = verdict(
			&[],
			&[(
				"bad.example.net".to_string(),
				"SOCIAL_ENGINEERING".to_string(),
			)],
		);
		assert!(phishing.strong);
	}

	#[tokio::test]
	async fn failed_dbl_lookups_are_remembered_briefly() {
		let cache = TtlCache::new(DBL_CACHE_MAX);
		let calls = AtomicUsize::new(0);
		let lookup = |_name: String| {
			calls.fetch_add(1, Ordering::SeqCst);
			async move { Lookup::Failed(reloop_dns::DnsFailure::Timeout) }
		};
		let sites = vec!["a.example".to_string(), "b.example".to_string()];
		assert!(
			check_dbl_with(&cache, "dbl.test", &sites, &lookup)
				.await
				.is_empty()
		);
		assert!(
			check_dbl_with(&cache, "dbl.test", &sites, &lookup)
				.await
				.is_empty()
		);
		assert_eq!(calls.load(Ordering::SeqCst), 2, "failures are cached");
	}

	/// A one-route HTTP server answering every request with `reply`;
	/// counts requests.
	async fn fake_safe_browsing(reply: Value, status: u16) -> (String, Arc<AtomicUsize>) {
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let count = Arc::new(AtomicUsize::new(0));
		let counter = count.clone();
		tokio::spawn(async move {
			loop {
				let Ok((mut socket, _)) = listener.accept().await else {
					return;
				};
				counter.fetch_add(1, Ordering::SeqCst);
				let mut buf = vec![0u8; 65536];
				let mut read = 0;
				loop {
					let n = socket.read(&mut buf[read..]).await.unwrap_or(0);
					if n == 0 {
						break;
					}
					read += n;
					let text = String::from_utf8_lossy(&buf[..read]).to_string();
					if let Some(split) = text.find("\r\n\r\n") {
						let length = text[..split]
							.lines()
							.find_map(|l| {
								let (k, v) = l.split_once(':')?;
								k.eq_ignore_ascii_case("content-length")
									.then(|| v.trim().parse::<usize>().ok())?
							})
							.unwrap_or(0);
						if read >= split + 4 + length {
							break;
						}
					}
				}
				let payload = reply.to_string();
				let response = format!(
					"HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
					payload.len()
				);
				let _ = socket.write_all(response.as_bytes()).await;
				let _ = socket.shutdown().await;
			}
		});
		(format!("http://{addr}/v4/threatMatches:find"), count)
	}

	#[tokio::test]
	async fn safe_browsing_matches_are_strong_and_cached() {
		let (endpoint, count) = fake_safe_browsing(
			json!({ "matches": [{
				"threatType": "SOCIAL_ENGINEERING",
				"threat": { "url": "https://bad.example.net/login" }
			}]}),
			200,
		)
		.await;
		let reputation = LinkReputation::safe_browsing_only("test-key", &endpoint);
		let client = reqwest::Client::new();
		let urls = vec![
			"https://bad.example.net/login".to_string(),
			"https://fine.example.org/".to_string(),
		];
		let v = reputation.check(&client, &[], &urls).await;
		assert!(v.strong);
		assert_eq!(
			v.evidence,
			vec!["safe_browsing:bad.example.net:social_engineering".to_string()]
		);
		assert_eq!(v.reasons, vec!["phish:safe_browsing".to_string()]);
		let again = reputation.check(&client, &[], &urls).await;
		assert_eq!(again, v);
		assert_eq!(count.load(Ordering::SeqCst), 1, "second check is cached");
	}

	#[tokio::test]
	async fn safe_browsing_gets_redacted_urls_and_trips_on_errors() {
		let (endpoint, count) = fake_safe_browsing(
			json!({ "matches": [{
				"threatType": "MALWARE",
				"threat": { "url": "https://bad.example.net/dl" }
			}]}),
			200,
		)
		.await;
		let reputation = LinkReputation::safe_browsing_only("k", &endpoint);
		let client = reqwest::Client::new();
		// The token in the query never leaves; the match is on the path.
		let v = reputation
			.check(
				&client,
				&[],
				&["https://bad.example.net/dl?token=secret#x".to_string()],
			)
			.await;
		assert!(v.strong);
		assert_eq!(count.load(Ordering::SeqCst), 1);

		let (endpoint, count) = fake_safe_browsing(json!({ "error": "quota" }), 429).await;
		let reputation = LinkReputation::safe_browsing_only("k", &endpoint);
		let urls = vec!["https://x.example.net/".to_string()];
		assert_eq!(
			reputation.check(&client, &[], &urls).await,
			LinkVerdict::default()
		);
		let other = vec!["https://y.example.net/".to_string()];
		assert_eq!(
			reputation.check(&client, &[], &other).await,
			LinkVerdict::default()
		);
		assert_eq!(
			count.load(Ordering::SeqCst),
			1,
			"breaker skips the second call"
		);
	}

	#[tokio::test]
	async fn safe_browsing_fails_open() {
		let client = reqwest::Client::new();
		let urls = vec!["https://x.example.net/".to_string()];
		let (endpoint, _) = fake_safe_browsing(json!({ "error": "quota" }), 429).await;
		let v = LinkReputation::safe_browsing_only("k", &endpoint)
			.check(&client, &[], &urls)
			.await;
		assert_eq!(v, LinkVerdict::default());
		let v = LinkReputation::safe_browsing_only("k", "http://127.0.0.1:9/x")
			.check(&client, &[], &urls)
			.await;
		assert_eq!(v, LinkVerdict::default());
		// An empty reply is "no match".
		let (endpoint, _) = fake_safe_browsing(json!({}), 200).await;
		let v = LinkReputation::safe_browsing_only("k", &endpoint)
			.check(&client, &[], &urls)
			.await;
		assert!(!v.strong);
	}

	#[tokio::test]
	async fn disabled_does_nothing() {
		let client = reqwest::Client::new();
		let v = LinkReputation::disabled()
			.check(
				&client,
				&["evil.xyz".to_string()],
				&["https://evil.xyz/".to_string()],
			)
			.await;
		assert_eq!(v, LinkVerdict::default());
	}
}
