//! `dns-lookup.service.ts`: records of one name (or PTR of one IP), the DNS
//! host, and quick SPF / DMARC / MX diagnostics.
//!
//! Every query goes through [`LookupDns`] (`state.dns` in production:
//! public resolvers, FQDN names, private A/AAAA answers dropped, 2.5 s
//! deadline). An ANY query costs 9 lookups, a typed one 3, a PTR one 1.

use std::{future::Future, net::IpAddr, time::Duration, time::Instant};

use reloop_dns::{DnsResolver, Lookup, MxRecord, RData, RecordType, SoaRecord};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::providers::{DnsProviderInfo, detect_dns_provider};
use crate::routes::tools::auth_checker::js;

/// Every lookup's deadline (`DEFAULT_TIMEOUT_MS`).
pub const LOOKUP_TIMEOUT: Duration = Duration::from_millis(2500);

/// The `recordType` values the schema accepts.
pub const RECORD_TYPES: [&str; 11] = [
	"ANY", "A", "AAAA", "MX", "TXT", "CNAME", "NS", "SOA", "CAA", "PTR", "SRV",
];

/// An A/AAAA answer: the address as text and its TTL when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressRecord {
	pub address: String,
	pub ttl: Option<u32>,
}

/// A CAA answer as Node's `resolveCaa` sees it (flags byte, tag, raw value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaaRecord {
	pub critical: u8,
	pub tag: String,
	pub value: Vec<u8>,
}

/// An SRV answer (Node `resolveSrv`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
	pub name: String,
	pub port: u16,
	pub priority: u16,
	pub weight: u16,
}

/// The lookups dns-lookup makes. Production: [`DnsResolver`].
pub trait LookupDns: Sync {
	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send;
	fn ns(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send;
	fn a(&self, name: &str) -> impl Future<Output = Lookup<AddressRecord>> + Send;
	fn aaaa(&self, name: &str) -> impl Future<Output = Lookup<AddressRecord>> + Send;
	fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send;
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send;
	fn cname(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send;
	fn soa(&self, name: &str) -> impl Future<Output = Lookup<SoaRecord>> + Send;
	fn caa(&self, name: &str) -> impl Future<Output = Lookup<CaaRecord>> + Send;
	fn srv(&self, name: &str) -> impl Future<Output = Lookup<SrvRecord>> + Send;
}

/// `state.dns` with the dns-lookup deadline.
pub struct PublicLookup(pub DnsResolver);

impl PublicLookup {
	pub fn new(dns: &DnsResolver) -> Self {
		Self(dns.with_deadline(LOOKUP_TIMEOUT))
	}
}

impl LookupDns for PublicLookup {
	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send {
		self.0.ptr(ip)
	}

	fn ns(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		self.0.ns(name)
	}

	async fn a(&self, name: &str) -> Lookup<AddressRecord> {
		// The shared resolver does not expose TTLs yet: `ttl` is null.
		self.0.a(name).await.map(|ips| {
			ips.into_iter()
				.map(|ip| AddressRecord {
					address: ip.to_string(),
					ttl: None,
				})
				.collect()
		})
	}

	async fn aaaa(&self, name: &str) -> Lookup<AddressRecord> {
		self.0.aaaa(name).await.map(|ips| {
			ips.into_iter()
				.map(|ip| AddressRecord {
					address: ip.to_string(),
					ttl: None,
				})
				.collect()
		})
	}

	fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send {
		self.0.mx(name)
	}

	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		self.0.txt_chunks(name)
	}

	fn cname(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		self.0.cname(name)
	}

	fn soa(&self, name: &str) -> impl Future<Output = Lookup<SoaRecord>> + Send {
		self.0.soa(name)
	}

	async fn caa(&self, name: &str) -> Lookup<CaaRecord> {
		self.0.records(name, RecordType::CAA).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::CAA(caa) => Some(CaaRecord {
						critical: caa.flags(),
						tag: caa.tag.clone(),
						value: caa.value.clone(),
					}),
					_ => None,
				})
				.collect()
		})
	}

	async fn srv(&self, name: &str) -> Lookup<SrvRecord> {
		self.0.records(name, RecordType::SRV).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::SRV(srv) => {
						let target = srv.target.to_ascii();
						Some(SrvRecord {
							name: target.strip_suffix('.').unwrap_or(&target).to_string(),
							port: srv.port,
							priority: srv.priority,
							weight: srv.weight,
						})
					}
					_ => None,
				})
				.collect()
		})
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FormattedDnsRecord {
	#[serde(rename = "type")]
	pub kind: String,
	pub name: String,
	pub value: String,
	/// Before `ttl`, as the TS object literals ordered it.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub priority: Option<u16>,
	pub ttl: Option<u32>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<Object>)]
	pub details: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DnsCategory {
	Dns,
	EmailAuth,
	Security,
	Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DnsStatus {
	Pass,
	Warn,
	Fail,
	Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DnsDiagnosticCheck {
	pub id: String,
	pub name: String,
	pub category: DnsCategory,
	pub status: DnsStatus,
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DnsSummary {
	pub total_records: usize,
	pub has_a: bool,
	pub has_aaaa: bool,
	pub has_mx: bool,
	pub has_txt: bool,
	pub has_cname: bool,
	pub has_ns: bool,
	pub has_soa: bool,
	pub has_dmarc: bool,
	pub has_spf: bool,
	pub dmarc_policy: Option<String>,
	pub spf_record: Option<String>,
}

/// The dns-lookup response body (`DnsLookupResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DnsLookupResult {
	pub query: String,
	pub domain: String,
	pub record_type: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub nameserver: Option<String>,
	pub provider: Option<DnsProviderInfo>,
	pub records: Vec<FormattedDnsRecord>,
	pub diagnostics: Vec<DnsDiagnosticCheck>,
	pub summary: DnsSummary,
}

/// `parseQueryInput`: `{target, requestedType}`.
pub fn parse_query_input(raw: &str) -> (String, String) {
	let mut input = js::trim(raw).to_lowercase();
	let mut requested = "ANY".to_string();

	// `^(a|aaaa|...|dkim):(.+)$`: `.` stops at line terminators.
	if let Some((prefix, rest)) = input.split_once(':')
		&& !rest.is_empty()
		&& !rest.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
		&& matches!(
			prefix,
			"a" | "aaaa"
				| "mx"
				| "txt"
				| "cname"
				| "ns"
				| "soa"
				| "caa"
				| "ptr"
				| "srv"
				| "any"
				| "dmarc"
				| "spf"
				| "dkim"
		) {
		let prefix = prefix.to_uppercase();
		let remainder = js::trim(rest).to_string();
		input = match prefix.as_str() {
			"DMARC" => {
				requested = "TXT".into();
				if remainder.starts_with("_dmarc.") {
					remainder
				} else {
					format!("_dmarc.{remainder}")
				}
			}
			"SPF" | "DKIM" => {
				requested = "TXT".into();
				remainder
			}
			_ => {
				requested = prefix;
				remainder
			}
		};
	}

	for scheme in ["http://", "https://"] {
		if let Some(rest) = input.strip_prefix(scheme) {
			input = rest.to_string();
			break;
		}
	}
	if let Some(cut) = input.find(['/', '?', '#']) {
		input.truncate(cut);
	}
	if input.ends_with('.') {
		input.pop();
	}
	let target = if js::is_ip(&input) {
		input
	} else {
		js::domain_to_ascii_or_input(&input)
	};
	(target, requested)
}

fn record(
	kind: &str,
	name: &str,
	value: impl Into<String>,
	ttl: Option<u32>,
) -> FormattedDnsRecord {
	FormattedDnsRecord {
		kind: kind.into(),
		name: name.into(),
		value: value.into(),
		ttl,
		priority: None,
		details: None,
	}
}

fn check(
	id: &str,
	name: &str,
	category: DnsCategory,
	status: DnsStatus,
	message: impl Into<String>,
	details: Option<String>,
) -> DnsDiagnosticCheck {
	DnsDiagnosticCheck {
		id: id.into(),
		name: name.into(),
		category,
		status,
		message: message.into(),
		details,
	}
}

/// Bytes as Node's `OneByteString` (latin-1) decodes them.
fn latin1(bytes: &[u8]) -> String {
	bytes.iter().map(|b| char::from(*b)).collect()
}

/// The CAA value line (`issue "..."`, else `JSON.stringify(caa)`).
fn caa_value(caa: &CaaRecord) -> String {
	let value = latin1(&caa.value);
	if !value.is_empty() {
		match caa.tag.as_str() {
			"issue" => return format!("issue \"{value}\""),
			"issuewild" => return format!("issuewild \"{value}\""),
			"iodef" => return format!("iodef \"{value}\""),
			_ => {}
		}
	}
	let mut object = Map::new();
	object.insert("critical".into(), json!(caa.critical));
	object.insert(caa.tag.clone(), Value::String(value));
	Value::Object(object).to_string()
}

/// `/p=(none|quarantine|reject)/i`'s first match, lowercased.
fn dmarc_policy(record: &str) -> Option<&'static str> {
	let lower = record.to_lowercase();
	lower.match_indices("p=").find_map(|(at, _)| {
		let rest = &lower[at + 2..];
		["none", "quarantine", "reject"]
			.into_iter()
			.find(|policy| rest.starts_with(policy))
	})
}

fn ptr_lookup_error(target: &str, lookup: &Lookup<String>) -> Option<String> {
	use reloop_dns::DnsFailure;
	match lookup {
		Lookup::Answer(_) | Lookup::NoData | Lookup::NxDomain => None,
		Lookup::Failed(DnsFailure::ServFail | DnsFailure::NotImp) => None,
		Lookup::Failed(DnsFailure::Timeout) => Some(format!(
			"PTR Lookup did not respond within {}ms",
			LOOKUP_TIMEOUT.as_millis()
		)),
		Lookup::Failed(failure) => Some(format!("getHostByAddr {} {target}", failure.node_code())),
	}
}

fn empty_summary(total_records: usize) -> DnsSummary {
	DnsSummary {
		total_records,
		has_a: false,
		has_aaaa: false,
		has_mx: false,
		has_txt: false,
		has_cname: false,
		has_ns: false,
		has_soa: false,
		has_dmarc: false,
		has_spf: false,
		dmarc_policy: None,
		spf_record: None,
	}
}

async fn reverse_lookup<D: LookupDns>(
	dns: &D,
	raw: &str,
	target: String,
	record_type: String,
	start: Instant,
) -> DnsLookupResult {
	let lookup = match target.parse::<IpAddr>() {
		Ok(ip) => dns.ptr(ip).await,
		// Node's `reverse` refuses anything that is not an IP address.
		Err(_) => Lookup::Failed(reloop_dns::DnsFailure::InvalidName),
	};
	let mut records = Vec::new();
	let mut diagnostics = Vec::new();
	const PTR: &str = "Reverse DNS (PTR)";
	match &lookup {
		Lookup::Answer(names) => {
			for name in names {
				records.push(record("PTR", &target, name.clone(), None));
			}
			diagnostics.push(check(
				"ptr-record",
				PTR,
				DnsCategory::Dns,
				DnsStatus::Pass,
				format!("Resolved {} PTR hostnames for {target}", names.len()),
				Some(names.join(", ")),
			));
		}
		_ => {
			let error = if target.parse::<IpAddr>().is_err() {
				Some(format!("getHostByAddr EINVAL {target}"))
			} else {
				ptr_lookup_error(&target, &lookup)
			};
			diagnostics.push(match error {
				Some(details) => check(
					"ptr-record",
					PTR,
					DnsCategory::Dns,
					DnsStatus::Fail,
					"PTR lookup failed or no reverse hostname found",
					Some(details),
				),
				None => check(
					"ptr-record",
					PTR,
					DnsCategory::Dns,
					DnsStatus::Warn,
					"No PTR record found for this IP address",
					None,
				),
			});
		}
	}
	DnsLookupResult {
		query: raw.to_string(),
		domain: target,
		record_type: if record_type == "ANY" {
			"PTR".into()
		} else {
			record_type
		},
		resolved_at: js::iso_now(),
		response_time_ms: start.elapsed().as_millis() as u64,
		nameserver: None,
		provider: None,
		summary: empty_summary(records.len()),
		records,
		diagnostics,
	}
}

/// `performDnsLookup`. `type_override` is the body's `recordType`.
pub async fn perform_dns_lookup<D: LookupDns>(
	dns: &D,
	raw: &str,
	type_override: Option<&str>,
) -> DnsLookupResult {
	let start = Instant::now();
	let (target, requested) = parse_query_input(raw);
	let record_type = match type_override {
		Some(t) if !t.is_empty() && t != "ANY" => t.to_string(),
		_ => requested,
	};

	if js::is_ip(&target) || record_type == "PTR" {
		return reverse_lookup(dns, raw, target, record_type, start).await;
	}

	let any = record_type == "ANY";
	let wants = |t: &str| any || record_type == t;
	let dmarc_target = if target.starts_with("_dmarc.") {
		target.clone()
	} else {
		format!("_dmarc.{target}")
	};

	// TS asked NS first, then the rest in parallel; all at once is the same
	// answer sooner.
	let (ns, a, aaaa, mx, txt, cname, soa, caa, srv, dmarc) = tokio::join!(
		dns.ns(&target),
		async {
			if wants("A") {
				dns.a(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("AAAA") {
				dns.aaaa(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("MX") {
				dns.mx(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("TXT") {
				dns.txt(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("CNAME") {
				dns.cname(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("SOA") {
				dns.soa(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if wants("CAA") {
				dns.caa(&target).await
			} else {
				Lookup::NoData
			}
		},
		async {
			if record_type == "SRV" {
				dns.srv(&target).await
			} else {
				Lookup::NoData
			}
		},
		dns.txt(&dmarc_target),
	);

	let mut records = Vec::new();
	let nameservers = ns.records();
	let mut primary_ns = nameservers.first().cloned();
	for name in &nameservers {
		records.push(record("NS", &target, name.clone(), None));
	}
	for (kind, list) in [("A", a), ("AAAA", aaaa)] {
		for address in list.records() {
			records.push(record(kind, &target, address.address, address.ttl));
		}
	}
	let mut mx = mx.records();
	mx.sort_by_key(|m| m.priority);
	for m in mx {
		records.push(FormattedDnsRecord {
			priority: Some(m.priority),
			..record("MX", &target, m.exchange, None)
		});
	}
	let mut spf_record: Option<String> = None;
	for chunks in txt.records() {
		let value = js::trim(&chunks.concat()).to_string();
		if value.starts_with("v=spf1") {
			spf_record = Some(value.clone());
		}
		records.push(record("TXT", &target, value, None));
	}
	for name in cname.records() {
		records.push(record("CNAME", &target, name, None));
	}
	if let Some(soa) = soa.records().into_iter().next() {
		// Node reports the 32-bit fields unsigned.
		let (refresh, retry, expire) = (soa.refresh as u32, soa.retry as u32, soa.expire as u32);
		let mut details = Map::new();
		details.insert("nsname".into(), json!(soa.nsname));
		details.insert("hostmaster".into(), json!(soa.hostmaster));
		details.insert("serial".into(), json!(soa.serial));
		details.insert("refresh".into(), json!(refresh));
		details.insert("retry".into(), json!(retry));
		details.insert("expire".into(), json!(expire));
		details.insert("minttl".into(), json!(soa.minttl));
		records.push(FormattedDnsRecord {
			details: Some(details),
			..record(
				"SOA",
				&target,
				format!(
					"{} {} (Serial: {}, Refresh: {refresh}, Retry: {retry}, Expire: {expire}, MinTTL: {})",
					soa.nsname, soa.hostmaster, soa.serial, soa.minttl
				),
				Some(soa.minttl),
			)
		});
		if primary_ns.is_none() {
			primary_ns = Some(soa.nsname);
		}
	}
	for caa in caa.records() {
		records.push(record("CAA", &target, caa_value(&caa), None));
	}
	for srv in srv.records() {
		let mut details = Map::new();
		details.insert("name".into(), json!(srv.name));
		details.insert("port".into(), json!(srv.port));
		details.insert("priority".into(), json!(srv.priority));
		details.insert("weight".into(), json!(srv.weight));
		records.push(FormattedDnsRecord {
			priority: Some(srv.priority),
			details: Some(details),
			..record("SRV", &target, format!("{}:{}", srv.name, srv.port), None)
		});
	}
	let mut dmarc_policy_found: Option<String> = None;
	for chunks in dmarc.records() {
		let value = js::trim(&chunks.concat()).to_string();
		if value.starts_with("v=DMARC1") {
			dmarc_policy_found = Some(dmarc_policy(&value).unwrap_or("none").to_string());
			if any || target.starts_with("_dmarc.") {
				records.push(record("TXT", &dmarc_target, value, None));
			}
		}
	}

	let provider = detect_dns_provider(&nameservers);
	let underscore = target.starts_with('_');
	let mut diagnostics = Vec::new();
	let total = records.len();
	diagnostics.push(if total > 0 {
		check(
			"dns-record-published",
			"DNS Record Published",
			DnsCategory::Dns,
			DnsStatus::Pass,
			format!(
				"Found {total} published DNS record{}",
				if total > 1 { "s" } else { "" }
			),
			None,
		)
	} else {
		check(
			"dns-record-published",
			"DNS Record Published",
			DnsCategory::Dns,
			DnsStatus::Fail,
			"No DNS records were found for this domain or query.",
			None,
		)
	});
	if let Some(provider) = &provider {
		diagnostics.push(check(
			"dns-provider",
			"DNS Hosting Provider",
			DnsCategory::Dns,
			DnsStatus::Info,
			format!(
				"Hosted on {} ({})",
				provider.name,
				provider.category.label()
			),
			primary_ns.as_ref().map(|ns| format!("Nameserver: {ns}")),
		));
	}
	let has = |kind: &str| records.iter().any(|r| r.kind == kind);
	if has("MX") {
		diagnostics.push(check(
			"mx-records",
			"Mail Exchange (MX)",
			DnsCategory::EmailAuth,
			DnsStatus::Pass,
			"Valid MX records configured for receiving email",
			None,
		));
	} else if !underscore && any {
		diagnostics.push(check(
			"mx-records",
			"Mail Exchange (MX)",
			DnsCategory::EmailAuth,
			DnsStatus::Warn,
			"No MX records found. Domain cannot receive incoming email.",
			None,
		));
	}
	if let Some(spf) = spf_record.as_deref().filter(|s| !s.is_empty()) {
		let permissive = spf.contains("+all") || spf.contains("?all");
		diagnostics.push(check(
			"spf-record",
			"SPF Record",
			DnsCategory::EmailAuth,
			if permissive {
				DnsStatus::Warn
			} else {
				DnsStatus::Pass
			},
			if permissive {
				"SPF record found but uses a permissive (+all/?all) policy"
			} else {
				"Valid SPF authorization record published"
			},
			Some(spf.to_string()),
		));
	} else if any && !underscore {
		diagnostics.push(check(
			"spf-record",
			"SPF Record",
			DnsCategory::EmailAuth,
			DnsStatus::Warn,
			"Missing SPF record. Senders might suffer spoofing or delivery issues.",
			None,
		));
	}
	if let Some(policy) = dmarc_policy_found.as_deref() {
		let strict = policy == "reject" || policy == "quarantine";
		diagnostics.push(check(
			"dmarc-policy",
			"DMARC Protection",
			DnsCategory::EmailAuth,
			if strict {
				DnsStatus::Pass
			} else {
				DnsStatus::Info
			},
			format!("DMARC record published with policy p={policy}"),
			Some(
				if strict {
					"Domain has strong protection against email spoofing"
				} else {
					"Monitoring policy active (p=none); consider enforcing p=quarantine or p=reject"
				}
				.into(),
			),
		));
	} else if any && !underscore {
		diagnostics.push(check(
			"dmarc-policy",
			"DMARC Protection",
			DnsCategory::EmailAuth,
			DnsStatus::Warn,
			"No DMARC policy published. Domain lacks spoof protection.",
			None,
		));
	}

	let summary = DnsSummary {
		total_records: 0,
		has_a: has("A"),
		has_aaaa: has("AAAA"),
		has_mx: has("MX"),
		has_txt: has("TXT"),
		has_cname: has("CNAME"),
		has_ns: has("NS"),
		has_soa: has("SOA"),
		has_dmarc: dmarc_policy_found.is_some(),
		has_spf: spf_record.as_deref().is_some_and(|s| !s.is_empty()),
		dmarc_policy: dmarc_policy_found,
		spf_record,
	};
	let records: Vec<FormattedDnsRecord> = if any {
		records
	} else {
		records
			.into_iter()
			.filter(|r| r.kind == record_type)
			.collect()
	};
	DnsLookupResult {
		query: raw.to_string(),
		domain: target,
		record_type,
		resolved_at: js::iso_now(),
		response_time_ms: start.elapsed().as_millis() as u64,
		nameserver: primary_ns,
		provider,
		summary: DnsSummary {
			total_records: records.len(),
			..summary
		},
		records,
		diagnostics,
	}
}
