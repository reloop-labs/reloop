//! One DNSBL query and how its answer is read (`dnsbl-query.ts`). Shared with
//! `domain_reputation`, which queries the domain lists.
//!
//! Query names are always `<subject>.<fixed zone>` (or the Spamhaus DQS form
//! `<subject>.<key>.<zone>.dq.spamhaus.net`), and they go to the DNSBL
//! resolver only. A failed or refused query is an `error`, never
//! `not_listed`. The DQS name contains the key: it is never logged, and the
//! key is masked in any error text.

use std::{
	future::Future,
	net::{IpAddr, Ipv4Addr},
	time::{Duration, Instant},
};

use reloop_dns::{DnsFailure, DnsResolver, Lookup};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::providers::{Category, Impact, ListType, Provider};

const QUERY_TIMEOUT: Duration = Duration::from_millis(2500);
const TXT_TIMEOUT: Duration = Duration::from_millis(1200);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListingStatus {
	Listed,
	NotListed,
	Error,
	Skipped,
}

/// One list's result (`DnsblItemResult`), in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DnsblItemResult {
	pub id: String,
	pub name: String,
	pub host: String,
	pub list_type: ListType,
	pub category: Category,
	pub impact: Impact,
	pub status: ListingStatus,
	pub is_listed: bool,
	pub response_codes: Vec<String>,
	pub response_time_ms: u64,
	pub delist_url: String,
	pub description: String,
	pub listed_targets: Vec<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub txt_record: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

impl DnsblItemResult {
	fn base(provider: &Provider, status: ListingStatus) -> Self {
		Self {
			id: provider.id.into(),
			name: provider.name.into(),
			host: provider.host.into(),
			list_type: provider.list_type,
			category: provider.category,
			impact: provider.impact,
			status,
			is_listed: status == ListingStatus::Listed,
			response_codes: Vec::new(),
			response_time_ms: 0,
			delist_url: provider.delist_url.into(),
			description: provider.description.into(),
			listed_targets: Vec::new(),
			txt_record: None,
			error: None,
		}
	}
}

/// The DNS a DNSBL query needs; the DNSBL resolver in production, fixtures
/// in tests.
pub trait DnsblDns: Sync {
	/// A records of `name`, unfiltered (answers are `127.0.0.x` codes).
	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send;
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send;
}

/// The DNSBL resolver with the TS deadlines (2.5 s per A query, 1.2 s for
/// the optional TXT reason).
#[derive(Clone)]
pub struct DnsblLookups {
	a: DnsResolver,
	txt: DnsResolver,
}

impl DnsblLookups {
	pub fn new(resolver: &DnsResolver) -> Self {
		Self {
			a: resolver.with_deadline(QUERY_TIMEOUT),
			txt: resolver.with_deadline(TXT_TIMEOUT),
		}
	}
}

impl DnsblDns for DnsblLookups {
	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send {
		self.a.a_unfiltered(name)
	}

	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		self.txt.txt_chunks(name)
	}
}

/// `dnsblQueryName`: the name to query for `subject` (a reversed IP or a
/// domain). Spamhaus lists use DQS when a key is configured.
pub fn query_name(subject: &str, provider: &Provider, dqs_key: Option<&str>) -> String {
	match (provider.dqs_zone, dqs_key.filter(|k| !k.is_empty())) {
		(Some(zone), Some(key)) => format!("{subject}.{key}.{zone}.dq.spamhaus.net"),
		_ => format!("{subject}.{}", provider.host),
	}
}

/// `reverseIpForDnsbl`: `192.0.2.1` → `1.2.0.192`; IPv6 nibble-reversed.
pub fn reverse_ip(ip: &str) -> String {
	match ip.parse::<IpAddr>() {
		Ok(IpAddr::V4(v4)) => {
			let [a, b, c, d] = v4.octets();
			format!("{d}.{c}.{b}.{a}")
		}
		Ok(IpAddr::V6(v6)) => {
			let hex: String = v6.segments().iter().map(|s| format!("{s:04x}")).collect();
			let nibbles: Vec<String> = hex.chars().rev().map(String::from).collect();
			nibbles.join(".")
		}
		Err(_) => ip.to_string(),
	}
}

fn is_rfc5782_error(code: &str) -> bool {
	code.starts_with("127.255.255.") || code == "127.0.0.255"
}

/// `evaluateListingStatus`: reads A answers per RFC 5782.
pub fn evaluate(
	addresses: &[String],
	refused_codes: &[&str],
) -> (ListingStatus, Vec<String>, Option<String>) {
	if addresses.is_empty() {
		return (ListingStatus::NotListed, Vec::new(), None);
	}
	if !refused_codes.is_empty()
		&& addresses
			.iter()
			.all(|code| refused_codes.contains(&code.as_str()))
	{
		return (
			ListingStatus::Error,
			Vec::new(),
			Some(format!(
				"Query refused ({}). This list blocked the resolver — not a clean result.",
				addresses.join(", ")
			)),
		);
	}
	if addresses.iter().all(|code| is_rfc5782_error(code)) {
		let refused = addresses.iter().any(|code| code == "127.255.255.254");
		return (
			ListingStatus::Error,
			Vec::new(),
			Some(if refused {
				"Query refused (127.255.255.254). This list blocked the resolver — not a clean result.".into()
			} else {
				"List returned an RFC 5782 error code — not a listing.".into()
			}),
		);
	}
	if addresses.iter().all(|code| !code.starts_with("127.")) {
		return (
			ListingStatus::Error,
			Vec::new(),
			Some("Resolver returned a non-127.0.0.0/8 address (possible NXDOMAIN hijack).".into()),
		);
	}
	let listed: Vec<String> = addresses
		.iter()
		.filter(|code| !is_rfc5782_error(code) && code.starts_with("127.") && *code != "127.0.0.1")
		.cloned()
		.collect();
	if listed.is_empty() {
		(ListingStatus::NotListed, Vec::new(), None)
	} else {
		(ListingStatus::Listed, listed, None)
	}
}

fn elapsed_ms(start: Instant) -> u64 {
	u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// `querySingleDnsbl`. `dqs_key` is only used to mask the key in error text.
pub async fn query_one<D: DnsblDns>(
	dns: &D,
	query_name: &str,
	target_label: &str,
	provider: &Provider,
	dqs_key: Option<&str>,
) -> DnsblItemResult {
	let start = Instant::now();
	let mut result = DnsblItemResult::base(provider, ListingStatus::NotListed);
	match dns.a(query_name).await {
		Lookup::Answer(ips) => {
			result.response_time_ms = elapsed_ms(start);
			let codes: Vec<String> = ips.iter().map(Ipv4Addr::to_string).collect();
			let (status, valid, error) = evaluate(&codes, provider.refused_codes);
			if status == ListingStatus::Listed {
				if let Lookup::Answer(records) = dns.txt(query_name).await {
					let flat: Vec<&str> = records.iter().flatten().map(String::as_str).collect();
					result.txt_record =
						Some(super::super::spam_check::js::trim(&flat.join(" ")).to_string());
				}
				result.listed_targets = vec![target_label.to_string()];
			}
			result.status = status;
			result.is_listed = status == ListingStatus::Listed;
			result.response_codes = valid;
			result.error = error;
		}
		// NXDOMAIN / NODATA / NOTIMP: not on the list.
		Lookup::NxDomain | Lookup::NoData | Lookup::Failed(DnsFailure::NotImp) => {
			result.response_time_ms = elapsed_ms(start);
		}
		Lookup::Failed(failure) => {
			result.response_time_ms = elapsed_ms(start);
			result.status = ListingStatus::Error;
			let message = match failure {
				DnsFailure::Timeout => format!(
					"{} DNSBL did not respond within {}ms",
					provider.name,
					QUERY_TIMEOUT.as_millis()
				),
				other => format!("queryA {} {query_name}", other.node_code()),
			};
			result.error = Some(match dqs_key.filter(|k| !k.is_empty()) {
				Some(key) => message.replace(key, "[key]"),
				None => message,
			});
		}
	}
	result
}

/// `skippedResult`.
pub fn skipped(provider: &Provider, reason: &str) -> DnsblItemResult {
	let mut result = DnsblItemResult::base(provider, ListingStatus::Skipped);
	result.error = Some(reason.to_string());
	result
}

/// `mergeIpListResults`: one row per list from its per-IP answers.
pub fn merge_ip_results(provider: &Provider, parts: Vec<DnsblItemResult>) -> DnsblItemResult {
	let Some(slowest) = parts.iter().map(|p| p.response_time_ms).max() else {
		return skipped(provider, "No IP addresses to query.");
	};
	let listed: Vec<&DnsblItemResult> = parts
		.iter()
		.filter(|p| p.status == ListingStatus::Listed)
		.collect();
	if let Some(first) = listed.first() {
		let mut merged = (*first).clone();
		merged.response_time_ms = slowest;
		merged.listed_targets = listed
			.iter()
			.flat_map(|p| p.listed_targets.clone())
			.collect();
		let mut codes: Vec<String> = Vec::new();
		for code in listed.iter().flat_map(|p| &p.response_codes) {
			if !codes.contains(code) {
				codes.push(code.clone());
			}
		}
		merged.response_codes = codes;
		merged.txt_record = Some(
			listed
				.iter()
				.filter_map(|p| p.txt_record.as_deref())
				.filter(|t| !t.is_empty())
				.collect::<Vec<_>>()
				.join(" "),
		);
		return merged;
	}
	if let Some(first) = parts.iter().find(|p| p.status == ListingStatus::NotListed) {
		let failed = parts
			.iter()
			.filter(|p| p.status == ListingStatus::Error)
			.count();
		let mut merged = first.clone();
		merged.response_time_ms = slowest;
		merged.error = (failed > 0).then(|| {
			format!(
				"{failed} of {} IP queries failed; none of the successful queries were listed.",
				parts.len()
			)
		});
		return merged;
	}
	if parts.iter().all(|p| p.status == ListingStatus::Skipped) {
		let reason = parts[0]
			.error
			.as_deref()
			.filter(|e| !e.is_empty())
			.unwrap_or("Skipped.");
		return skipped(provider, reason);
	}
	let mut merged = parts[0].clone();
	merged.status = ListingStatus::Error;
	merged.is_listed = false;
	merged.response_time_ms = slowest;
	merged.error = Some(
		parts
			.iter()
			.find_map(|p| p.error.clone().filter(|e| !e.is_empty()))
			.unwrap_or_else(|| "All IP queries failed.".into()),
	);
	merged
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlocklistVerdict {
	Clean,
	Listed,
	Inconclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Aggregate {
	pub verdict: BlocklistVerdict,
	pub is_clean: bool,
	pub listed_count: usize,
	pub clean_count: usize,
	pub error_count: usize,
	pub skipped_count: usize,
}

/// `aggregateVerdict`: listed if any list hit; clean only when every
/// high-impact list answered.
pub fn aggregate(results: &[DnsblItemResult]) -> Aggregate {
	let count = |status| results.iter().filter(|r| r.status == status).count();
	let listed_count = count(ListingStatus::Listed);
	let high = || results.iter().filter(|r| r.impact == Impact::High);
	let high_answered = high()
		.filter(|r| matches!(r.status, ListingStatus::Listed | ListingStatus::NotListed))
		.count();
	let high_errors = high().filter(|r| r.status == ListingStatus::Error).count();
	let verdict = if listed_count > 0 {
		BlocklistVerdict::Listed
	} else if high_errors > 0 || high_answered == 0 {
		BlocklistVerdict::Inconclusive
	} else {
		BlocklistVerdict::Clean
	};
	Aggregate {
		verdict,
		is_clean: verdict == BlocklistVerdict::Clean,
		listed_count,
		clean_count: count(ListingStatus::NotListed),
		error_count: count(ListingStatus::Error),
		skipped_count: count(ListingStatus::Skipped),
	}
}

#[cfg(test)]
pub mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use super::{
		super::providers::{DOMAIN_PROVIDERS, IP_PROVIDERS},
		*,
	};

	/// DNS fixture: names map to A answers / TXT answers; unknown names are
	/// NXDOMAIN. Records every name asked.
	#[derive(Default)]
	pub struct FakeDnsbl {
		pub a: HashMap<String, Lookup<Ipv4Addr>>,
		pub txt: HashMap<String, Lookup<Vec<String>>>,
		pub asked: Mutex<Vec<String>>,
	}

	impl DnsblDns for FakeDnsbl {
		fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send {
			self.asked.lock().unwrap().push(name.to_string());
			let answer = self.a.get(name).cloned().unwrap_or(Lookup::NxDomain);
			async move { answer }
		}

		fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
			let answer = self.txt.get(name).cloned().unwrap_or(Lookup::NxDomain);
			async move { answer }
		}
	}

	fn provider(id: &str) -> &'static Provider {
		IP_PROVIDERS
			.iter()
			.chain(&DOMAIN_PROVIDERS)
			.find(|p| p.id == id)
			.unwrap()
	}

	fn codes(list: &[&str]) -> Vec<String> {
		list.iter().map(|s| s.to_string()).collect()
	}

	#[test]
	fn query_names() {
		assert_eq!(
			query_name("2.0.0.127", provider("spamhaus-zen"), None),
			"2.0.0.127.zen.spamhaus.org"
		);
		assert_eq!(
			query_name("example.com", provider("spamhaus-dbl"), Some("")),
			"example.com.dbl.spamhaus.org"
		);
		assert_eq!(
			query_name("2.0.0.127", provider("spamhaus-zen"), Some("abc123")),
			"2.0.0.127.abc123.zen.dq.spamhaus.net"
		);
		assert_eq!(
			query_name("example.com", provider("spamhaus-dbl"), Some("abc123")),
			"example.com.abc123.dbl.dq.spamhaus.net"
		);
		assert_eq!(
			query_name("2.0.0.127", provider("barracuda"), Some("abc123")),
			"2.0.0.127.b.barracudacentral.org"
		);
	}

	#[test]
	fn reverses_ips() {
		assert_eq!(reverse_ip("192.0.2.1"), "1.2.0.192");
		assert_eq!(
			reverse_ip("2001:db8::1"),
			"1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2"
		);
		assert_eq!(
			reverse_ip("::ffff:1.2.3.4"),
			"4.0.3.0.2.0.1.0.f.f.f.f.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0"
		);
	}

	#[test]
	fn evaluates_rfc5782_answers() {
		assert_eq!(
			evaluate(&codes(&["127.0.0.2"]), &[]),
			(ListingStatus::Listed, codes(&["127.0.0.2"]), None)
		);
		assert_eq!(
			evaluate(&codes(&["127.0.0.1"]), &[]),
			(ListingStatus::NotListed, vec![], None)
		);
		let (status, valid, error) = evaluate(&codes(&["127.255.255.254"]), &[]);
		assert_eq!((status, valid.len()), (ListingStatus::Error, 0));
		assert!(error.unwrap().contains("127.255.255.254"));
		assert_eq!(evaluate(&[], &[]).0, ListingStatus::NotListed);
		assert_eq!(evaluate(&codes(&["8.8.8.8"]), &[]).0, ListingStatus::Error);
		let (status, _, error) = evaluate(&codes(&["127.0.0.1"]), &["127.0.0.1"]);
		assert_eq!(status, ListingStatus::Error);
		assert!(error.unwrap().contains("refused"));
		assert_eq!(
			evaluate(&codes(&["127.0.0.14"]), &["127.0.0.1"]).1,
			codes(&["127.0.0.14"])
		);
		assert_eq!(
			evaluate(&codes(&["127.0.0.255"]), &[]).2.as_deref(),
			Some("List returned an RFC 5782 error code — not a listing.")
		);
	}

	fn item(id: &str, status: ListingStatus, impact: Impact) -> DnsblItemResult {
		let mut result = DnsblItemResult::base(provider("barracuda"), status);
		result.id = id.into();
		result.impact = impact;
		result
	}

	#[test]
	fn aggregates_verdicts() {
		use ListingStatus::*;
		let result = aggregate(&[
			item("zen", Listed, Impact::High),
			item("spamcop", NotListed, Impact::High),
		]);
		assert_eq!(
			(result.verdict, result.is_clean, result.listed_count),
			(BlocklistVerdict::Listed, false, 1)
		);
		let result = aggregate(&[
			item("zen", Error, Impact::High),
			item("spamcop", NotListed, Impact::High),
		]);
		assert_eq!(result.verdict, BlocklistVerdict::Inconclusive);
		let result = aggregate(&[
			item("zen", NotListed, Impact::High),
			item("spamcop", NotListed, Impact::High),
			item("uce", Error, Impact::Low),
		]);
		assert_eq!(
			(result.verdict, result.error_count),
			(BlocklistVerdict::Clean, 1)
		);
		assert_eq!(
			aggregate(&[item("x", Skipped, Impact::High)]).verdict,
			BlocklistVerdict::Inconclusive
		);
	}

	#[tokio::test]
	async fn failed_queries_are_errors_and_the_dqs_key_is_masked() {
		let mut dns = FakeDnsbl::default();
		let name = "2.0.0.127.SECRETKEY.zen.dq.spamhaus.net";
		dns.a
			.insert(name.into(), Lookup::Failed(DnsFailure::ServFail));
		let result = query_one(
			&dns,
			name,
			"127.0.0.2",
			provider("spamhaus-zen"),
			Some("SECRETKEY"),
		)
		.await;
		assert_eq!(result.status, ListingStatus::Error);
		let error = result.error.unwrap();
		assert!(!error.contains("SECRETKEY"), "{error}");
		assert_eq!(
			error,
			"queryA ESERVFAIL 2.0.0.127.[key].zen.dq.spamhaus.net"
		);

		dns.a.insert(
			"t.zen.spamhaus.org".into(),
			Lookup::Failed(DnsFailure::Timeout),
		);
		let result = query_one(
			&dns,
			"t.zen.spamhaus.org",
			"x",
			provider("spamhaus-zen"),
			None,
		)
		.await;
		assert_eq!(
			result.error.as_deref(),
			Some("Spamhaus ZEN DNSBL did not respond within 2500ms")
		);

		dns.a.insert(
			"n.zen.spamhaus.org".into(),
			Lookup::Failed(DnsFailure::NotImp),
		);
		let result = query_one(
			&dns,
			"n.zen.spamhaus.org",
			"x",
			provider("spamhaus-zen"),
			None,
		)
		.await;
		assert_eq!(result.status, ListingStatus::NotListed);
	}

	#[tokio::test]
	async fn listings_carry_codes_targets_and_txt() {
		let mut dns = FakeDnsbl::default();
		let name = "2.0.0.127.zen.spamhaus.org";
		dns.a.insert(
			name.into(),
			Lookup::Answer(vec![
				Ipv4Addr::new(127, 0, 0, 2),
				Ipv4Addr::new(127, 0, 0, 10),
			]),
		);
		dns.txt.insert(
			name.into(),
			Lookup::Answer(vec![
				vec!["Listed ".into(), "by".into()],
				vec!["SBL ".into()],
			]),
		);
		let result = query_one(&dns, name, "127.0.0.2", provider("spamhaus-zen"), None).await;
		assert_eq!(result.status, ListingStatus::Listed);
		assert!(result.is_listed);
		assert_eq!(result.response_codes, codes(&["127.0.0.2", "127.0.0.10"]));
		assert_eq!(result.listed_targets, codes(&["127.0.0.2"]));
		assert_eq!(result.txt_record.as_deref(), Some("Listed  by SBL"));
	}

	#[test]
	fn merges_per_ip_parts() {
		use ListingStatus::*;
		let zen = provider("spamhaus-zen");
		let mut a = DnsblItemResult::base(zen, Listed);
		a.response_codes = codes(&["127.0.0.2"]);
		a.listed_targets = codes(&["1.1.1.1"]);
		a.response_time_ms = 5;
		let mut b = a.clone();
		b.listed_targets = codes(&["2.2.2.2"]);
		b.response_codes = codes(&["127.0.0.2", "127.0.0.4"]);
		b.txt_record = Some("why".into());
		b.response_time_ms = 9;
		let merged = merge_ip_results(zen, vec![a, b, DnsblItemResult::base(zen, NotListed)]);
		assert_eq!(merged.listed_targets, codes(&["1.1.1.1", "2.2.2.2"]));
		assert_eq!(merged.response_codes, codes(&["127.0.0.2", "127.0.0.4"]));
		assert_eq!(merged.txt_record.as_deref(), Some("why"));
		assert_eq!(merged.response_time_ms, 9);

		let mut failed = DnsblItemResult::base(zen, Error);
		failed.error = Some("boom".into());
		let merged = merge_ip_results(
			zen,
			vec![DnsblItemResult::base(zen, NotListed), failed.clone()],
		);
		assert_eq!(merged.status, NotListed);
		assert_eq!(
			merged.error.as_deref(),
			Some("1 of 2 IP queries failed; none of the successful queries were listed.")
		);
		// The first part with any error text wins, a skip reason included (TS).
		let merged = merge_ip_results(zen, vec![skipped(zen, "nope"), failed.clone()]);
		assert_eq!(
			(merged.status, merged.error.as_deref()),
			(Error, Some("nope"))
		);
		let merged = merge_ip_results(zen, vec![failed, skipped(zen, "nope")]);
		assert_eq!(
			(merged.status, merged.error.as_deref()),
			(Error, Some("boom"))
		);
		let merged = merge_ip_results(zen, vec![skipped(zen, "v6 only")]);
		assert_eq!(
			(merged.status, merged.error.as_deref()),
			(Skipped, Some("v6 only"))
		);
		assert_eq!(
			merge_ip_results(zen, vec![]).error.as_deref(),
			Some("No IP addresses to query.")
		);
	}
}
