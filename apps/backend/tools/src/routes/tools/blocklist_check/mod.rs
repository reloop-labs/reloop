//! `blocklist-check`: about 45 public DNSBL zones over up to 10 IPs (SPF 5,
//! MX 3, web 2) or a raw IP, plus the domain URI lists. Port of
//! `routes/tools/blocklist-check`.
//!
//! Zone queries go to the DNSBL resolver only (`state.dnsbl`), target
//! resolution to the public one (`state.dns`). Results are cached for 300 s
//! under `blocklist-check` (shape: the body), and a miss costs 450 units of
//! the global DNS budget.

pub mod input;
pub mod providers;
pub mod query;

use std::{collections::HashMap, time::Instant};

use axum::{
	Json,
	body::Bytes,
	extract::{Query, State, rejection::QueryRejection},
};
use futures_util::future::join_all;
use reloop_service::{ApiResult, error::ApiErrorBody};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use self::{
	input::{CheckedIp, InputType, IpSource, IpVersion, TargetDns},
	providers::{DOMAIN_PROVIDERS, IP_PROVIDERS},
	query::{BlocklistVerdict, DnsblDns, DnsblItemResult, DnsblLookups},
};
use crate::{
	config::limits::dns_cost,
	errors,
	fanout::{CacheShape, FanoutSpec},
	routes::tools::spam_check::request::{self, Input},
	state::AppState,
};

const SPEC: FanoutSpec = FanoutSpec {
	tool: "blocklist-check",
	ttl_seconds: 300,
	dns_cost: dns_cost::BLOCKLIST,
	shape: CacheShape::Body,
};

/// `blocklistCheckBody`.
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct BlocklistCheckBody {
	/// Domain name, IPv4 address, or IPv6 address (e.g. example.com, 198.51.100.1).
	#[schema(min_length = 1, max_length = 255, example = "reloop.sh")]
	target: String,
}

/// `blocklistCheckResponse`, in schema order. Also the cached value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlocklistCheckResult {
	pub target: String,
	pub input_type: InputType,
	pub ip_version: Option<IpVersion>,
	pub resolved_ip: Option<String>,
	pub hostname: Option<String>,
	pub checked_ips: Vec<CheckedIp>,
	pub spf_includes: Vec<String>,
	pub spf_ranges: Vec<String>,
	pub ip_note: Option<String>,
	pub verdict: BlocklistVerdict,
	pub is_clean: bool,
	pub total_checked: usize,
	pub listed_count: usize,
	pub clean_count: usize,
	pub error_count: usize,
	pub skipped_count: usize,
	pub scan_duration_ms: u64,
	pub results: Vec<DnsblItemResult>,
	pub recommendations: Vec<String>,
}

/// The DNS a check needs: public resolver for the target, DNSBL resolver
/// for the zones, and the DQS key.
pub struct CheckDeps<'a, T: TargetDns, Z: DnsblDns> {
	pub target: &'a T,
	pub zones: &'a Z,
	pub dqs_key: Option<&'a str>,
}

/// Validates the raw target before anything is charged or cached.
pub fn validate(raw: &str) -> ApiResult<input::ParsedTarget> {
	let parsed = input::parse_target(raw);
	if parsed.target.is_empty() {
		return Err(errors::blocklist_empty_input());
	}
	if parsed.input_type == InputType::Domain && !input::is_plausible_domain(&parsed.target) {
		return Err(errors::blocklist_invalid_target());
	}
	Ok(parsed)
}

fn recommendations(
	verdict: BlocklistVerdict,
	listed_count: usize,
	error_count: usize,
	ip_note: Option<&str>,
) -> Vec<String> {
	let mut lines = vec![match verdict {
		BlocklistVerdict::Listed => format!(
			"Listed on {listed_count} blocklist(s). Review the listed providers below for removal and remediation steps."
		),
		BlocklistVerdict::Inconclusive => "No listings confirmed, but some high-impact lists did not respond. Try querying again or testing with a dedicated IP.".into(),
		BlocklistVerdict::Clean => "All queried public DNS blocklists returned clean. Your sending server and domain are not currently blocked on major public lists.".into(),
	}];
	if error_count > 0 {
		lines.push(format!(
			"{error_count} list(s) timed out or refused queries (public DNS resolvers are often rate-limited by some DNSBLs)."
		));
	}
	if let Some(note) = ip_note {
		lines.push(note.to_string());
	}
	lines
}

async fn query_ip_lists<Z: DnsblDns>(
	zones: &Z,
	checked: &[CheckedIp],
	dqs_key: Option<&str>,
) -> Vec<DnsblItemResult> {
	if checked.is_empty() {
		return IP_PROVIDERS
			.iter()
			.map(|p| {
				query::skipped(
					p,
					"No sending IP to query. Enter an IP, or publish ip4:/ip6: in SPF.",
				)
			})
			.collect();
	}
	join_all(IP_PROVIDERS.iter().map(|provider| async move {
		let parts = join_all(checked.iter().map(|item| async move {
			let supported = match item.version {
				IpVersion::Ipv6 => provider.supports_ipv6,
				IpVersion::Ipv4 => provider.supports_ipv4,
			};
			if !supported {
				return query::skipped(
					provider,
					match item.version {
						IpVersion::Ipv6 => "This list does not publish an IPv6 zone.",
						IpVersion::Ipv4 => "This list does not publish an IPv4 zone.",
					},
				);
			}
			let name = query::query_name(&query::reverse_ip(&item.ip), provider, dqs_key);
			query::query_one(zones, &name, &item.ip, provider, dqs_key).await
		}))
		.await;
		query::merge_ip_results(provider, parts)
	}))
	.await
}

/// `queryDomainProviders`: the URI lists for one domain.
pub async fn query_domain_lists<Z: DnsblDns>(
	zones: &Z,
	domain: &str,
	dqs_key: Option<&str>,
) -> Vec<DnsblItemResult> {
	join_all(DOMAIN_PROVIDERS.iter().map(|provider| async move {
		let name = query::query_name(domain, provider, dqs_key);
		query::query_one(zones, &name, domain, provider, dqs_key).await
	}))
	.await
}

fn push_unique(checked: &mut Vec<CheckedIp>, ips: Vec<String>, take: usize, source: IpSource) {
	let mut unique: Vec<String> = Vec::new();
	for ip in ips {
		if !unique.contains(&ip) {
			unique.push(ip);
		}
	}
	for ip in unique.into_iter().take(take) {
		if !checked.iter().any(|c| c.ip == ip) {
			checked.push(CheckedIp {
				version: input::ip_version_of(&ip),
				ip,
				source,
			});
		}
	}
}

/// `checkBlocklistController` for a validated target.
pub async fn check<T: TargetDns, Z: DnsblDns>(
	deps: &CheckDeps<'_, T, Z>,
	parsed: input::ParsedTarget,
) -> BlocklistCheckResult {
	let started = Instant::now();
	let mut checked: Vec<CheckedIp> = Vec::new();
	let mut spf_includes = Vec::new();
	let mut spf_ranges = Vec::new();
	let mut ip_note = None;
	let hostname;

	if parsed.input_type == InputType::Ip {
		checked.push(CheckedIp {
			ip: parsed.target.clone(),
			source: IpSource::Input,
			version: parsed
				.ip_version
				.unwrap_or_else(|| input::ip_version_of(&parsed.target)),
		});
		hostname = input::reverse_hostname(deps.target, &parsed.target).await;
		if parsed.ip_version == Some(IpVersion::Ipv4)
			&& input::is_private_or_reserved_ipv4(&parsed.target)
		{
			ip_note = Some("This address is private or reserved. DNSBL hits on RFC1918 space are not meaningful for public mail delivery. 127.0.0.2 is the RFC 5782 test listing and is expected to be listed.".to_string());
		}
	} else {
		hostname = Some(parsed.target.clone());
		// TS looked SPF up first, then MX and A together; the answers don't
		// depend on each other, so all three run at once.
		let (spf, mx, web) = tokio::join!(
			input::lookup_spf(deps.target, &parsed.target),
			input::mx_ips(deps.target, &parsed.target),
			input::web_ips(deps.target, &parsed.target),
		);
		push_unique(&mut checked, spf.ips.clone(), 5, IpSource::Spf);
		push_unique(&mut checked, mx, 3, IpSource::Mx);
		push_unique(&mut checked, web, 2, IpSource::A);
		if !checked.is_empty() {
			let mut labels: Vec<&str> = Vec::new();
			for item in &checked {
				let label = match item.source {
					IpSource::Spf => "SPF dedicated IPs",
					IpSource::Mx => "MX mail server IP",
					IpSource::A => "website hosting IP",
					IpSource::Input => "IP",
				};
				if !labels.contains(&label) {
					labels.push(label);
				}
			}
			ip_note = Some(format!(
				"Queried {} for IP blocklists.",
				labels.join(" and ")
			));
		} else if !spf.ranges.is_empty() {
			let first: Vec<&str> = spf.ranges.iter().take(3).map(String::as_str).collect();
			ip_note = Some(format!(
				"SPF publishes CIDR ranges ({}) rather than single sending IPs. Enter a specific SMTP IP to check IP lists.",
				first.join(", ")
			));
		}
		spf_includes = spf.includes;
		spf_ranges = spf.ranges;
	}

	let domain_lists = async {
		if parsed.input_type == InputType::Domain {
			query_domain_lists(deps.zones, &parsed.target, deps.dqs_key).await
		} else {
			DOMAIN_PROVIDERS
				.iter()
				.map(|p| {
					query::skipped(p, "Domain URI lists are not queried for a raw IP address.")
				})
				.collect()
		}
	};
	let (ip_results, domain_results) = tokio::join!(
		query_ip_lists(deps.zones, &checked, deps.dqs_key),
		domain_lists
	);
	let mut results = ip_results;
	results.extend(domain_results);
	let stats = query::aggregate(&results);

	BlocklistCheckResult {
		resolved_ip: checked.first().map(|c| c.ip.clone()),
		recommendations: recommendations(
			stats.verdict,
			stats.listed_count,
			stats.error_count,
			ip_note.as_deref(),
		),
		target: parsed.target,
		input_type: parsed.input_type,
		ip_version: parsed.ip_version,
		hostname,
		checked_ips: checked,
		spf_includes,
		spf_ranges,
		ip_note,
		verdict: stats.verdict,
		is_clean: stats.is_clean,
		total_checked: results.len(),
		listed_count: stats.listed_count,
		clean_count: stats.clean_count,
		error_count: stats.error_count,
		skipped_count: stats.skipped_count,
		scan_duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
		results,
	}
}

async fn run(state: &AppState, input: &Input) -> ApiResult<Json<BlocklistCheckResult>> {
	let raw = input.required("target", 1, 255)?;
	// Rejected before any DNS, cache or budget.
	let parsed = validate(&raw)?;
	let target_dns = state.dns.with_deadline(input::RESOLVE_TIMEOUT);
	let zones = DnsblLookups::new(&state.dnsbl.0);
	let dqs_key = state.config.spamhaus_dqs_key.as_deref();
	let result = state
		.fanout
		.run(SPEC, &raw, || async {
			let deps = CheckDeps {
				target: &target_dns,
				zones: &zones,
				dqs_key,
			};
			Ok(check(&deps, parsed).await)
		})
		.await?;
	tracing::info!(
		target = %result.target,
		listed_count = result.listed_count,
		is_clean = result.is_clean,
		"Queried public DNSBL zones"
	);
	Ok(Json(result))
}

/// Blocklist check
///
/// Queries 35 IP DNSBLs and 7 domain URI lists (42 public DNS zones). These are DNS blocklists, not websites. Failed or refused queries are errors, not clean. Public and rate limited per IP. The target is logged; results are not stored.
#[utoipa::path(post, path = "/v1/blocklist-check", tag = "Tools",
	request_body = BlocklistCheckBody,
	responses(
		(status = 200, description = "Per-list results and the verdict", body = BlocklistCheckResult),
		(status = 400, description = "Empty or invalid target", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "The global DNS budget is spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Bytes,
) -> ApiResult<Json<BlocklistCheckResult>> {
	run(&state, &request::body(&body)?).await
}

/// `GET /v1/blocklist-check` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<BlocklistCheckResult>> {
	run(&state, &request::query(query)?).await
}

#[cfg(test)]
mod tests {
	use std::net::{IpAddr, Ipv4Addr};

	use reloop_dns::{Lookup, MxRecord};

	use super::{
		input::tests::FakeTargetDns,
		query::{ListingStatus, tests::FakeDnsbl},
		*,
	};

	#[test]
	fn rejects_empty_and_implausible_targets() {
		assert_eq!(validate("").unwrap_err().body.message, "No target provided");
		assert_eq!(
			validate("   ").unwrap_err().body.message,
			"No target provided"
		);
		assert_eq!(
			validate("notadomain").unwrap_err().body.message,
			"Invalid domain or IP"
		);
		assert!(validate("example.com").is_ok());
		assert!(validate("192.0.2.1").is_ok());
	}

	fn deps<'a>(
		target: &'a FakeTargetDns,
		zones: &'a FakeDnsbl,
	) -> CheckDeps<'a, FakeTargetDns, FakeDnsbl> {
		CheckDeps {
			target,
			zones,
			dqs_key: None,
		}
	}

	/// Golden: `checkBlocklistController("127.0.0.2")` with every zone
	/// answering NXDOMAIN except ZEN (listed) and the PTR missing.
	#[tokio::test]
	async fn an_ip_target() {
		let target = FakeTargetDns::default();
		let mut zones = FakeDnsbl::default();
		zones.a.insert(
			"2.0.0.127.zen.spamhaus.org".into(),
			Lookup::Answer(vec![Ipv4Addr::new(127, 0, 0, 2)]),
		);
		zones.a.insert(
			"2.0.0.127.bl.spamcop.net".into(),
			Lookup::Failed(reloop_dns::DnsFailure::ServFail),
		);
		let result = check(&deps(&target, &zones), validate("127.0.0.2").unwrap()).await;
		let mut json = serde_json::to_value(&result).unwrap();
		json["scanDurationMs"] = 0.into();
		for row in json["results"].as_array_mut().unwrap() {
			row["responseTimeMs"] = 0.into();
		}
		let want: serde_json::Value =
			serde_json::from_str(include_str!("testdata/ip_target.json")).unwrap();
		assert_eq!(
			serde_json::to_string(&json).unwrap(),
			serde_json::to_string(&want).unwrap()
		);
		// Only names under the fixed zones were queried.
		let asked = zones.asked.lock().unwrap();
		assert_eq!(asked.len(), 35);
		assert!(asked.iter().all(|name| name.starts_with("2.0.0.127.")));
	}

	#[tokio::test]
	async fn a_domain_target_collects_spf_mx_and_web_ips() {
		let mut target = FakeTargetDns::default();
		target.txt.insert(
			"example.com".into(),
			vec![vec![
				"v=spf1 ip4:192.0.2.10 ip4:192.0.2.10 ip6:2001:db8::5 ".into(),
				"ip4:198.51.100.0/24 include:_spf.google.com -all".into(),
			]],
		);
		target.mx.insert(
			"example.com".into(),
			vec![MxRecord {
				exchange: "mx.example.com".into(),
				priority: 10,
			}],
		);
		target.a.insert(
			"mx.example.com".into(),
			vec![Ipv4Addr::new(192, 0, 2, 10), Ipv4Addr::new(192, 0, 2, 20)],
		);
		target
			.a
			.insert("example.com".into(), vec![Ipv4Addr::new(203, 0, 113, 7)]);
		target.ptr.insert(
			IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)),
			vec!["unused".into()],
		);
		let zones = FakeDnsbl::default();
		let result = check(&deps(&target, &zones), validate("Example.com").unwrap()).await;
		let ips: Vec<(&str, IpSource)> = result
			.checked_ips
			.iter()
			.map(|c| (c.ip.as_str(), c.source))
			.collect();
		assert_eq!(
			ips,
			[
				("192.0.2.10", IpSource::Spf),
				("2001:db8::5", IpSource::Spf),
				("192.0.2.20", IpSource::Mx),
				("203.0.113.7", IpSource::A),
			]
		);
		assert_eq!(result.hostname.as_deref(), Some("example.com"));
		assert_eq!(result.spf_includes, ["_spf.google.com"]);
		assert_eq!(result.spf_ranges, ["198.51.100.0/24"]);
		assert_eq!(
			result.ip_note.as_deref(),
			Some(
				"Queried SPF dedicated IPs and MX mail server IP and website hosting IP for IP blocklists."
			)
		);
		assert_eq!(result.total_checked, 42);
		assert_eq!(result.verdict, BlocklistVerdict::Clean);
		// ZEN answers for IPv6; the others skip that address but still answer.
		let zen = &result.results[0];
		assert_eq!(zen.status, ListingStatus::NotListed);
		let spamcop = result.results.iter().find(|r| r.id == "spamcop").unwrap();
		assert_eq!(spamcop.status, ListingStatus::NotListed);
		// 35 lists × 3 IPv4 + ZEN's IPv6 + 7 domain lists.
		assert_eq!(zones.asked.lock().unwrap().len(), 35 * 3 + 1 + 7);
	}

	#[tokio::test]
	async fn a_domain_with_only_ranges_explains_why() {
		let mut target = FakeTargetDns::default();
		target.txt.insert(
			"ranges.com".into(),
			vec![vec![
				"v=spf1 ip4:198.51.100.0/24 ip6:2001:db8::/48 -all".into(),
			]],
		);
		let zones = FakeDnsbl::default();
		let result = check(&deps(&target, &zones), validate("ranges.com").unwrap()).await;
		assert!(result.checked_ips.is_empty());
		assert_eq!(result.resolved_ip, None);
		assert_eq!(
			result.ip_note.as_deref(),
			Some(
				"SPF publishes CIDR ranges (198.51.100.0/24, 2001:db8::/48) rather than single sending IPs. Enter a specific SMTP IP to check IP lists."
			)
		);
		assert_eq!(result.skipped_count, 35);
		// Domain lists answered NXDOMAIN: clean, since the high-impact domain lists answered.
		assert_eq!(result.verdict, BlocklistVerdict::Clean);
	}
}
