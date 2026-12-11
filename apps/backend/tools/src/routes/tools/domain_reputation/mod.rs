//! `domain-reputation`: one score from authentication (the auth-checker
//! report), the domain DNSBLs, domain age (RDAP) and DNS health (A, NS,
//! PTR and a TLS handshake). Port of `routes/tools/domain-reputation`.
//! Cached for 300 s under `domain-reputation` (shape: the body); a miss
//! costs 80 units of the global DNS budget.
//!
//! A/NS/PTR go through the public resolver (private answers dropped), the
//! DNSBL zones through the DNSBL resolver, and the TLS probe only ever
//! dials a public address (see [`tls`]).

pub mod tls;

use std::{
	collections::HashMap,
	future::Future,
	net::{IpAddr, Ipv4Addr},
	time::Instant,
};

use axum::{
	Json,
	body::Bytes,
	extract::{Query, State, rejection::QueryRejection},
};
use chrono::Utc;
use reloop_dns::{DnsResolver, filter::is_blocked_hostname};
use reloop_service::{ApiResult, error::ApiErrorBody};
use reloop_webhook_delivery::http::PinnedClient;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use self::tls::SslInfo;
use crate::{
	config::limits::{MAX_INPUT_LENGTH, dns_cost},
	errors,
	fanout::{CacheShape, FanoutSpec},
	routes::tools::{
		auth_checker::{CheckStatus, DomainAuthReport, check_domain_auth, clean_domain_input},
		blocklist_check::{
			self,
			providers::Impact,
			query::{self, BlocklistVerdict, DnsblItemResult, DnsblLookups, ListingStatus},
		},
		domain_age::{
			self, LiveLookups,
			evaluate::{AgeVerdict, DomainAgeReport},
			rdap,
		},
		spam_check::{
			js,
			request::{self, Input},
		},
	},
	state::AppState,
};

const SPEC: FanoutSpec = FanoutSpec {
	tool: "domain-reputation",
	ttl_seconds: 300,
	dns_cost: dns_cost::DOMAIN_REPUTATION,
	shape: CacheShape::Body,
};

/// `domainReputationBody`.
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct DomainReputationBody {
	/// Root or sending domain to assess reputation for.
	#[schema(min_length = 1, max_length = 400, example = "reloop.sh")]
	domain: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
	Pass,
	Warn,
	Fail,
}

impl Status {
	fn as_str(self) -> &'static str {
		match self {
			Self::Pass => "pass",
			Self::Warn => "warn",
			Self::Fail => "fail",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
	Pass,
	Warn,
	Fail,
	Info,
}

impl From<Status> for CheckOutcome {
	fn from(status: Status) -> Self {
		match status {
			Status::Pass => Self::Pass,
			Status::Warn => Self::Warn,
			Status::Fail => Self::Fail,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
	Excellent,
	Good,
	Fair,
	Poor,
	Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
	Mature,
	Established,
	Warming,
	Young,
	New,
	Unknown,
}

impl Tier {
	fn as_str(self) -> &'static str {
		match self {
			Self::Mature => "mature",
			Self::Established => "established",
			Self::Warming => "warming",
			Self::Young => "young",
			Self::New => "new",
			Self::Unknown => "unknown",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckCategory {
	Authentication,
	Blocklist,
	DomainAge,
	DnsHealth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CategoryResult {
	pub score: i64,
	pub weight: i64,
	pub status: Status,
	pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Breakdown {
	pub authentication: CategoryResult,
	pub blocklist: CategoryResult,
	pub domain_age: CategoryResult,
	pub dns_health: CategoryResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpfDetail {
	pub exists: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub record: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub qualifier: Option<String>,
	pub status: Status,
	pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DkimDetail {
	pub detected: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub selector: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub record: Option<String>,
	pub status: Status,
	pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DmarcDetail {
	pub exists: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub record: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub policy: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub pct: Option<i64>,
	pub status: Status,
	pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuthenticationDetails {
	pub spf: SpfDetail,
	pub dkim: DkimDetail,
	pub dmarc: DmarcDetail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
	pub zone: String,
	pub name: String,
	pub listed: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub return_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlocklistDetails {
	pub clean_count: usize,
	pub listed_count: usize,
	pub total_checked: usize,
	pub listings: Vec<Listing>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AgeDetails {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub age_days: Option<i64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub created_date: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub expiry_date: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub registrar: Option<String>,
	pub tier: Tier,
	pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct MxRecord {
	pub exchange: String,
	pub priority: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DnsHealthDetails {
	pub mx_records: Vec<MxRecord>,
	pub a_records: Vec<String>,
	pub ns_records: Vec<String>,
	pub has_ptr: bool,
	pub ssl_valid: bool,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ssl_days_remaining: Option<i64>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub ssl_issuer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Details {
	pub authentication: AuthenticationDetails,
	pub blocklist: BlocklistDetails,
	pub domain_age: AgeDetails,
	pub dns_health: DnsHealthDetails,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ReputationCheck {
	pub id: String,
	pub category: CheckCategory,
	pub label: String,
	pub status: CheckOutcome,
	pub detail: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub record: Option<String>,
}

/// `domainReputationResponse`, in schema order. Also the cached value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainReputationResult {
	pub domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub score: i64,
	pub grade: String,
	pub verdict: Verdict,
	pub verdict_label: String,
	pub breakdown: Breakdown,
	pub details: Details,
	pub checks: Vec<ReputationCheck>,
	pub recommendations: Vec<String>,
}

/// A/NS/PTR/TLS facts (`inspectDnsHealth`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DnsHealth {
	pub a_records: Vec<String>,
	pub ns_records: Vec<String>,
	pub has_ptr: bool,
	pub ssl: SslInfo,
}

/// `normalizeDomain` (reputation flavour): cleaned, no port, no `www.`.
pub fn normalize_domain(input: &str) -> String {
	let cleaned = clean_domain_input(input);
	let host = cleaned.split(':').next().unwrap_or("");
	match host.get(..4) {
		Some(prefix) if prefix.eq_ignore_ascii_case("www.") => host[4..].to_string(),
		_ => host.to_string(),
	}
}

/// `isValidDomain`: LDH labels, a non-numeric TLD, and not an internal name.
pub fn is_valid_domain(domain: &str) -> bool {
	if domain.is_empty() || domain.len() > 253 {
		return false;
	}
	let labels: Vec<&str> = domain.split('.').collect();
	if labels.len() < 2 {
		return false;
	}
	let ldh = |label: &&str| {
		let b = label.as_bytes();
		!b.is_empty()
			&& b.len() <= 63
			&& b[0].is_ascii_alphanumeric()
			&& b[b.len() - 1].is_ascii_alphanumeric()
			&& b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
	};
	if !labels.iter().all(ldh) {
		return false;
	}
	// An all-numeric TLD is an IP literal in disguise (0x7f.1, 127.1).
	if labels
		.last()
		.is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
	{
		return false;
	}
	!is_blocked_hostname(domain)
}

/// Validates the raw input (before any cache, budget or DNS).
pub fn validate(raw: &str) -> ApiResult<String> {
	let domain = normalize_domain(raw);
	if domain.is_empty() {
		return Err(errors::domain_reputation_empty_input());
	}
	if !is_valid_domain(&domain) {
		return Err(errors::domain_reputation_invalid_domain());
	}
	Ok(domain)
}

/// What a reputation check asks the outside world.
pub trait ReputationLookups: Sync {
	fn auth(&self, domain: &str) -> impl Future<Output = Option<DomainAuthReport>> + Send;
	fn age(&self, domain: &str) -> impl Future<Output = Option<DomainAgeReport>> + Send;
	fn domain_lists(&self, domain: &str) -> impl Future<Output = Vec<DnsblItemResult>> + Send;
	fn dns_health(&self, domain: &str) -> impl Future<Output = DnsHealth> + Send;
}

/// Production lookups.
pub struct Live<'a> {
	pub dns: &'a DnsResolver,
	pub zones: DnsblLookups,
	pub http: &'a PinnedClient,
	pub dqs_key: Option<&'a str>,
}

impl ReputationLookups for Live<'_> {
	async fn auth(&self, domain: &str) -> Option<DomainAuthReport> {
		check_domain_auth(self.dns, domain, None).await.ok()
	}

	async fn age(&self, domain: &str) -> Option<DomainAgeReport> {
		let lookups = LiveLookups {
			dns: self.dns,
			http: self.http,
		};
		domain_age::check_domain_age(&lookups, domain).await.ok()
	}

	async fn domain_lists(&self, domain: &str) -> Vec<DnsblItemResult> {
		blocklist_check::query_domain_lists(&self.zones, domain, self.dqs_key).await
	}

	async fn dns_health(&self, domain: &str) -> DnsHealth {
		let (a, ns) = tokio::join!(self.dns.a(domain), self.dns.ns(domain));
		let a_records: Vec<Ipv4Addr> = a.records();
		let first = a_records.first().copied().map(IpAddr::V4);
		let (ssl, has_ptr) = tokio::join!(tls::check_ssl(domain, first), async {
			match first {
				Some(ip) => !self.dns.ptr(ip).await.as_slice().is_empty(),
				None => false,
			}
		});
		DnsHealth {
			a_records: a_records.iter().map(Ipv4Addr::to_string).collect(),
			ns_records: ns.records(),
			has_ptr,
			ssl,
		}
	}
}

/// `checkDomainReputation` for a validated domain.
pub async fn check<L: ReputationLookups>(lookups: &L, domain: &str) -> DomainReputationResult {
	let started = Instant::now();
	let (auth, age, lists, health) = tokio::join!(
		lookups.auth(domain),
		lookups.age(domain),
		lookups.domain_lists(domain),
		lookups.dns_health(domain),
	);
	let mut result = assemble(domain, auth.as_ref(), age.as_ref(), &lists, health);
	result.resolved_at = rdap::iso(Utc::now());
	result.response_time_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
	result
}

fn status_of(status: Option<CheckStatus>) -> Status {
	match status {
		Some(CheckStatus::Pass) => Status::Pass,
		Some(CheckStatus::Warn) => Status::Warn,
		_ => Status::Fail,
	}
}

fn band(score: i64, pass: i64, warn: i64) -> Status {
	if score >= pass {
		Status::Pass
	} else if score >= warn {
		Status::Warn
	} else {
		Status::Fail
	}
}

fn non_empty(value: Option<&String>) -> Option<String> {
	value.filter(|v| !v.is_empty()).cloned()
}

/// The scoring half of `checkDomainReputation`: pure, so the golden tests
/// cover it. `resolvedAt` and `responseTimeMs` are set by the caller.
pub fn assemble(
	domain: &str,
	auth: Option<&DomainAuthReport>,
	age: Option<&DomainAgeReport>,
	lists: &[DnsblItemResult],
	health: DnsHealth,
) -> DomainReputationResult {
	// 1. Authentication (35%).
	let auth_score = i64::from(auth.map_or(0, |a| a.score)).clamp(0, 100);
	let auth_status = band(auth_score, 75, 45);
	let spf_status = status_of(auth.map(|a| a.spf.status));
	// DKIM selectors can't be enumerated: "not found on common selectors" is
	// unknown, not a failure.
	let dkim_unknown =
		auth.is_some_and(|a| !a.dkim.published && a.dkim.status == CheckStatus::Info);
	let dkim_status = match auth.map(|a| a.dkim.status) {
		Some(CheckStatus::Pass) => Status::Pass,
		Some(CheckStatus::Warn) => Status::Warn,
		_ if dkim_unknown => Status::Warn,
		_ => Status::Fail,
	};
	let dmarc_status = status_of(auth.map(|a| a.dmarc.status));

	let spf_summary = match auth.filter(|a| a.spf.published) {
		Some(a) => format!(
			"SPF record published with qualifier '{}' ({}/10 lookups).",
			a.spf
				.qualifier
				.as_deref()
				.filter(|q| !q.is_empty())
				.unwrap_or("~all"),
			a.spf.lookup_count
		),
		None => "No SPF record published.".into(),
	};
	let dkim_summary = match auth.filter(|a| a.dkim.published) {
		Some(a) => format!(
			"DKIM active on selector '{}'{}.",
			a.dkim
				.selector
				.as_deref()
				.filter(|s| !s.is_empty())
				.unwrap_or("default"),
			match a.dkim.key_length.filter(|k| *k != 0) {
				Some(bits) => format!(
					" ({bits}-bit {})",
					a.dkim
						.algorithm
						.as_deref()
						.filter(|s| !s.is_empty())
						.unwrap_or("rsa")
				),
				None => String::new(),
			}
		),
		None if dkim_unknown => "No DKIM key found on common selectors. Selectors can't be discovered from DNS, so DKIM may still be active under your provider's selector.".into(),
		None => "No DKIM record found.".into(),
	};
	let dmarc_summary = match auth.filter(|a| a.dmarc.published) {
		Some(a) => format!(
			"DMARC policy is set to '{}' (pct={}%).",
			a.dmarc
				.policy
				.as_deref()
				.filter(|p| !p.is_empty())
				.unwrap_or("none"),
			a.dmarc.percentage.unwrap_or(100)
		),
		None => format!("No DMARC record detected at _dmarc.{domain}"),
	};

	// 2. Domain blocklists (30%). Only a real NXDOMAIN is clean.
	let stats = query::aggregate(lists);
	let inconclusive = stats.verdict == BlocklistVerdict::Inconclusive;
	let listed: Vec<&DnsblItemResult> = lists
		.iter()
		.filter(|r| r.status == ListingStatus::Listed)
		.collect();
	let high_listed = listed.iter().any(|r| r.impact == Impact::High);
	let listed_count = stats.listed_count;
	let total = lists.len();
	let blocklist_score = if high_listed || listed_count > 1 {
		0
	} else if listed_count == 1 {
		50
	} else if inconclusive {
		75
	} else {
		100
	};
	let blocklist_status = if high_listed || listed_count > 1 {
		Status::Fail
	} else if listed_count == 1 || inconclusive {
		Status::Warn
	} else {
		Status::Pass
	};
	let listings = lists
		.iter()
		.map(|r| Listing {
			zone: [r.host.as_str(), r.id.as_str()]
				.into_iter()
				.find(|s| !s.is_empty())
				.unwrap_or("unknown")
				.to_string(),
			name: r.name.clone(),
			listed: r.is_listed || r.status == ListingStatus::Listed,
			return_code: r.response_codes.first().filter(|c| !c.is_empty()).cloned(),
		})
		.collect();

	// 3. Domain age (20%).
	let (tier, age_score) = match age.map(|a| a.verdict) {
		Some(AgeVerdict::Mature) => (Tier::Mature, 100),
		Some(AgeVerdict::Established) => (Tier::Established, 80),
		Some(AgeVerdict::Warming) => (Tier::Warming, 65),
		Some(AgeVerdict::Cold) => (Tier::Young, 35),
		Some(AgeVerdict::TooNew) => (Tier::New, 15),
		_ => (Tier::Unknown, 50),
	};
	let age_status = band(age_score, 70, 50);
	let age_days = age.and_then(|a| a.age.age_days);
	let age_summary = age.map(|a| a.summary.clone()).filter(|s| !s.is_empty());

	// 4. DNS and infrastructure (15%).
	let mx_records: Vec<MxRecord> = auth
		.map(|a| {
			a.mx.records
				.iter()
				.map(|m| MxRecord {
					exchange: m.exchange.clone(),
					priority: m.priority,
				})
				.collect()
		})
		.unwrap_or_default();
	let null_mx = auth.is_some_and(|a| a.mx.status == CheckStatus::Info && !a.mx.published);
	let nameservers = match age.filter(|a| !a.nameservers.hosts.is_empty()) {
		Some(a) => a.nameservers.hosts.clone(),
		None => health.ns_records.clone(),
	};
	let mut dns_points = 0;
	if !mx_records.is_empty() {
		dns_points += 5;
	}
	if !health.a_records.is_empty() {
		dns_points += 4;
	}
	if nameservers.len() >= 2 {
		dns_points += 3;
	}
	if health.ssl.valid {
		dns_points += 3;
	}
	let dns_score = (js::round(f64::from(dns_points) / 15.0 * 100.0) as i64).min(100);
	let dns_status = band(dns_score, 75, 50);

	let weighted = js::round(
		auth_score as f64 * 0.35
			+ blocklist_score as f64 * 0.3
			+ age_score as f64 * 0.2
			+ dns_score as f64 * 0.15,
	) as i64;
	let score = if high_listed {
		weighted.min(39)
	} else if listed_count > 0 {
		weighted.min(69)
	} else {
		weighted
	};

	let (grade, verdict, verdict_label) = if score >= 90 {
		(
			"A+",
			Verdict::Excellent,
			"Outstanding reputation. Maximum deliverability confidence.",
		)
	} else if score >= 80 {
		(
			"A",
			Verdict::Good,
			"Strong reputation. Well protected against spam classification.",
		)
	} else if score >= 70 {
		(
			"B",
			Verdict::Good,
			"Good reputation with minor authentication or policy recommendations.",
		)
	} else if score >= 55 {
		(
			"C",
			Verdict::Fair,
			"Fair reputation. Vulnerable to deliverability degradation or impersonation.",
		)
	} else if score >= 40 {
		(
			"D",
			Verdict::Poor,
			"Poor reputation. Missing critical records or flagged on blocklists.",
		)
	} else {
		(
			"F",
			Verdict::Critical,
			"Critical issues detected. High risk of inbox rejection.",
		)
	};
	let mut verdict_label = verdict_label.to_string();
	let listed_names = listed
		.iter()
		.map(|r| r.name.as_str())
		.collect::<Vec<_>>()
		.join(", ");
	if high_listed {
		verdict_label = format!(
			"Listed on {listed_names}. Mail mentioning this domain is likely to be rejected or junked until it is delisted."
		);
	} else if null_mx && listed_count == 0 {
		verdict_label = "This domain is set up to send and receive no email (null MX). The score reflects its anti-spoofing protection, not sending reputation.".into();
	}

	let mx_provider = auth.and_then(|a| non_empty(a.mx.provider.as_ref()));
	let ns_provider = age.and_then(|a| non_empty(a.nameservers.provider.as_ref()));
	let check = |id: &str,
	             category,
	             label: &str,
	             status: CheckOutcome,
	             detail: String,
	             record: Option<String>| ReputationCheck {
		id: id.into(),
		category,
		label: label.into(),
		status,
		detail,
		record,
	};
	let checks = vec![
		check(
			"auth_spf",
			CheckCategory::Authentication,
			"SPF Record",
			spf_status.into(),
			spf_summary.clone(),
			auth.and_then(|a| non_empty(a.spf.raw_record.as_ref())),
		),
		check(
			"auth_dkim",
			CheckCategory::Authentication,
			"DKIM Signature",
			if dkim_unknown {
				CheckOutcome::Info
			} else {
				dkim_status.into()
			},
			dkim_summary.clone(),
			auth.and_then(|a| non_empty(a.dkim.raw_record.as_ref())),
		),
		check(
			"auth_dmarc",
			CheckCategory::Authentication,
			"DMARC Policy",
			dmarc_status.into(),
			dmarc_summary.clone(),
			auth.and_then(|a| non_empty(a.dmarc.raw_record.as_ref())),
		),
		check(
			"blocklist_domain",
			CheckCategory::Blocklist,
			"Domain & URI Blocklists",
			blocklist_status.into(),
			if listed_count > 0 {
				format!("Flagged on {listed_count} of {total} domain blocklists: {listed_names}.")
			} else if stats.error_count > 0 || total == 0 {
				format!(
					"Not listed on {} of {total} domain blocklists; {} could not be queried, so the result is incomplete.",
					stats.clean_count,
					if stats.error_count > 0 {
						stats.error_count.to_string()
					} else {
						"all".into()
					}
				)
			} else {
				format!(
					"Clean across all {} monitored domain DNS blocklist zones.",
					stats.clean_count
				)
			},
			None,
		),
		check(
			"age_maturity",
			CheckCategory::DomainAge,
			"Domain Age & Warmup Stage",
			age_status.into(),
			age_summary
				.clone()
				.unwrap_or_else(|| match age_days.filter(|d| *d != 0) {
					Some(days) => format!("Domain is {days} days old."),
					None => "Domain age could not be verified.".into(),
				}),
			None,
		),
		check(
			"dns_mx",
			CheckCategory::DnsHealth,
			"Mail Server Routing (MX)",
			if !mx_records.is_empty() {
				CheckOutcome::Pass
			} else if null_mx {
				CheckOutcome::Info
			} else {
				CheckOutcome::Fail
			},
			if !mx_records.is_empty() {
				format!(
					"{} MX server(s) configured{}.",
					mx_records.len(),
					mx_provider.map(|p| format!(" ({p})")).unwrap_or_default()
				)
			} else if null_mx {
				"Null MX published (RFC 7505): this domain explicitly accepts no email.".into()
			} else {
				"No MX records found for receiving reply mail.".into()
			},
			None,
		),
		check(
			"dns_resolution",
			CheckCategory::DnsHealth,
			"A / AAAA Address Resolution",
			if health.a_records.is_empty() {
				CheckOutcome::Fail
			} else {
				CheckOutcome::Pass
			},
			if health.a_records.is_empty() {
				"Domain does not resolve to an IPv4 (A) record.".into()
			} else {
				format!("Resolves to IP: {}", health.a_records.join(", "))
			},
			None,
		),
		check(
			"dns_ns",
			CheckCategory::DnsHealth,
			"Authoritative Nameservers",
			if nameservers.len() >= 2 {
				CheckOutcome::Pass
			} else {
				CheckOutcome::Warn
			},
			format!(
				"{} authoritative nameserver(s) detected{}.",
				nameservers.len(),
				ns_provider.map(|p| format!(" ({p})")).unwrap_or_default()
			),
			None,
		),
		check(
			"infra_ssl",
			CheckCategory::DnsHealth,
			"Web TLS/SSL Certificate",
			if health.ssl.valid {
				CheckOutcome::Pass
			} else {
				CheckOutcome::Info
			},
			if health.ssl.valid {
				format!(
					"Valid TLS certificate ({} days remaining, issued by {}).",
					health
						.ssl
						.days_remaining
						.map_or("undefined".to_string(), |d| d.to_string()),
					health
						.ssl
						.issuer
						.as_deref()
						.filter(|i| !i.is_empty())
						.unwrap_or("trusted CA")
				)
			} else {
				"No active TLS certificate found on port 443.".into()
			},
			None,
		),
	];

	let mut recommendations: Vec<String> = Vec::new();
	match auth {
		Some(a) if !a.spf.warnings.is_empty() => {
			recommendations.extend(a.spf.warnings.iter().cloned())
		}
		Some(a) if a.spf.published => {}
		_ => recommendations.push(
			"Publish an SPF record with 'v=spf1 ... ~all' to authorize sending servers.".into(),
		),
	}
	match auth {
		Some(a) if !a.dmarc.warnings.is_empty() => {
			recommendations.extend(a.dmarc.warnings.iter().cloned());
		}
		Some(a) if a.dmarc.published => {}
		_ => recommendations.push(format!(
			"Add a DMARC policy at '_dmarc.{domain}' to protect against email spoofing."
		)),
	}
	if listed_count > 0 {
		for item in lists
			.iter()
			.filter(|r| r.is_listed || r.status == ListingStatus::Listed)
		{
			recommendations.push(format!(
				"Request delisting from {} ({}) after investigating recent outbound sending.",
				item.name, item.host
			));
		}
	}
	if let Some(age) = age {
		for warning in &age.warnings {
			if !recommendations.contains(warning) {
				recommendations.push(warning.clone());
			}
		}
	}
	if recommendations.is_empty() {
		recommendations.push("All domain reputation checks passed. Maintain high sender reputation by monitoring engagement and spam complaint rates below 0.1%.".into());
	}

	DomainReputationResult {
		domain: domain.to_string(),
		resolved_at: String::new(),
		response_time_ms: 0,
		score,
		grade: grade.into(),
		verdict,
		verdict_label,
		breakdown: Breakdown {
			authentication: CategoryResult {
				score: auth_score,
				weight: 35,
				status: auth_status,
				summary: format!(
					"SPF {}, DKIM {}, DMARC {}",
					spf_status.as_str(),
					dkim_status.as_str(),
					dmarc_status.as_str()
				),
			},
			blocklist: CategoryResult {
				score: blocklist_score,
				weight: 30,
				status: blocklist_status,
				summary: format!("{}/{total} domain blocklists clean", stats.clean_count),
			},
			domain_age: CategoryResult {
				score: age_score,
				weight: 20,
				status: age_status,
				summary: match age_days {
					Some(days) => format!("{days} days old ({})", tier.as_str()),
					None => format!("Stage: {}", tier.as_str()),
				},
			},
			dns_health: CategoryResult {
				score: dns_score,
				weight: 15,
				status: dns_status,
				summary: format!(
					"{} MX, {} NS, SSL {}",
					mx_records.len(),
					nameservers.len(),
					if health.ssl.valid {
						"active"
					} else {
						"inactive"
					}
				),
			},
		},
		details: Details {
			authentication: AuthenticationDetails {
				spf: SpfDetail {
					exists: auth.is_some_and(|a| a.spf.published),
					record: auth.and_then(|a| non_empty(a.spf.raw_record.as_ref())),
					qualifier: auth.and_then(|a| non_empty(a.spf.qualifier.as_ref())),
					status: spf_status,
					detail: spf_summary,
				},
				dkim: DkimDetail {
					detected: auth.is_some_and(|a| a.dkim.published),
					selector: auth.and_then(|a| non_empty(a.dkim.selector.as_ref())),
					record: auth.and_then(|a| non_empty(a.dkim.raw_record.as_ref())),
					status: dkim_status,
					detail: dkim_summary,
				},
				dmarc: DmarcDetail {
					exists: auth.is_some_and(|a| a.dmarc.published),
					record: auth.and_then(|a| non_empty(a.dmarc.raw_record.as_ref())),
					policy: auth.and_then(|a| non_empty(a.dmarc.policy.as_ref())),
					pct: auth.and_then(|a| a.dmarc.percentage),
					status: dmarc_status,
					detail: dmarc_summary,
				},
			},
			blocklist: BlocklistDetails {
				clean_count: stats.clean_count,
				listed_count,
				total_checked: total,
				listings,
			},
			domain_age: AgeDetails {
				age_days,
				created_date: age.and_then(|a| non_empty(a.age.created_at.as_ref())),
				expiry_date: age.and_then(|a| non_empty(a.age.expires_at.as_ref())),
				registrar: age.and_then(|a| non_empty(a.registry.registrar.as_ref())),
				tier,
				detail: age_summary.unwrap_or_else(|| "Domain age evaluation.".into()),
			},
			dns_health: DnsHealthDetails {
				mx_records,
				a_records: health.a_records,
				ns_records: nameservers,
				has_ptr: health.has_ptr,
				ssl_valid: health.ssl.valid,
				ssl_days_remaining: health.ssl.days_remaining,
				ssl_issuer: health.ssl.issuer,
			},
		},
		checks,
		recommendations,
	}
}

async fn run(state: &AppState, input: &Input) -> ApiResult<Json<DomainReputationResult>> {
	let raw = input.required("domain", 1, MAX_INPUT_LENGTH)?;
	let domain = validate(&raw)?;
	let lookups = Live {
		dns: &state.dns,
		zones: DnsblLookups::new(&state.dnsbl.0),
		http: state.http,
		dqs_key: state.config.spamhaus_dqs_key.as_deref(),
	};
	let result = state
		.fanout
		.run(SPEC, &raw, || async { Ok(check(&lookups, &domain).await) })
		.await?;
	tracing::info!(
		domain = %result.domain,
		score = result.score,
		grade = %result.grade,
		verdict = ?result.verdict,
		"Audited domain reputation"
	);
	Ok(Json(result))
}

/// Domain reputation check
///
/// Evaluates sender domain reputation across email authentication (SPF, DKIM, DMARC), real-time DNS blocklists (Spamhaus, URIBL, SURBL), domain age, and DNS health.
#[utoipa::path(post, path = "/v1/domain-reputation", tag = "Tools",
	request_body = DomainReputationBody,
	responses(
		(status = 200, description = "Score, breakdown, checks and recommendations", body = DomainReputationResult),
		(status = 400, description = "Empty or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "The global DNS budget is spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Bytes,
) -> ApiResult<Json<DomainReputationResult>> {
	run(&state, &request::body(&body)?).await
}

/// `GET /v1/domain-reputation` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<DomainReputationResult>> {
	run(&state, &request::query(query)?).await
}

#[cfg(test)]
mod tests;
