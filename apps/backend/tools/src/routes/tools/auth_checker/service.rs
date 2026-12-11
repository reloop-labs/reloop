//! SPF / DKIM / DMARC / MX / BIMI / MTA-STS evaluation, a port of
//! `auth-checker.service.ts`. Reused by spoof-checker, who-sends and
//! domain-reputation through [`check_domain_auth`].
//!
//! Every user-visible string, score and verdict matches the TS service.
//! Lookups run concurrently (TS ran them one after another); results are
//! assembled in the TS order, so the report is the same.

use std::time::{Duration, Instant};

use reloop_dns::{Lookup, MxRecord};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
	dns::AuthDns,
	js::{self, first_in_order},
};

/// MX, SPF and DMARC lookups (`DEFAULT_TIMEOUT_MS`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(2500);
/// Each DKIM selector.
pub const DKIM_TIMEOUT: Duration = Duration::from_millis(1200);
/// BIMI and MTA-STS.
pub const BONUS_TIMEOUT: Duration = Duration::from_millis(1000);

/// Selectors tried when the caller names none, in this order.
pub const COMMON_DKIM_SELECTORS: [&str; 12] = [
	"s1",
	"google",
	"default",
	"k1",
	"mail",
	"selector1",
	"smtp",
	"k2",
	"mandrill",
	"sendgrid",
	"postmark",
	"ses",
];

/// What `checkDomainAuth` threw: the input is empty or an IP address.
pub const INVALID_DOMAIN_MESSAGE: &str = "Please enter a valid domain name (e.g. stripe.com).";

/// Outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
	Pass,
	Warn,
	Fail,
	Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AuthCategory {
	Spf,
	Dkim,
	Dmarc,
	Mx,
	Security,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuthDiagnosticCheck {
	pub id: String,
	pub name: String,
	pub category: AuthCategory,
	pub status: CheckStatus,
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub details: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthSpfResult {
	pub status: CheckStatus,
	pub published: bool,
	pub raw_record: Option<String>,
	pub qualifier: Option<String>,
	pub lookup_count: u32,
	pub mechanisms: Vec<String>,
	pub includes: Vec<String>,
	pub ip4: Vec<String>,
	pub ip6: Vec<String>,
	pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthDkimResult {
	pub status: CheckStatus,
	pub published: bool,
	pub selector: Option<String>,
	pub raw_record: Option<String>,
	pub public_key: Option<String>,
	pub key_length: Option<u32>,
	pub algorithm: Option<String>,
	pub tested_selectors: Vec<String>,
	pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthDmarcResult {
	pub status: CheckStatus,
	pub published: bool,
	pub raw_record: Option<String>,
	pub policy: Option<String>,
	pub subdomain_policy: Option<String>,
	pub percentage: Option<i64>,
	pub rua: Vec<String>,
	pub ruf: Vec<String>,
	pub dkim_alignment: Option<String>,
	pub spf_alignment: Option<String>,
	pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct AuthMxRecord {
	pub exchange: String,
	pub priority: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuthMxResult {
	pub status: CheckStatus,
	pub published: bool,
	pub provider: Option<String>,
	pub records: Vec<AuthMxRecord>,
	pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthBimiResult {
	pub status: CheckStatus,
	pub published: bool,
	pub raw_record: Option<String>,
	pub svg_url: Option<String>,
	pub vmc_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AuthMtaStsResult {
	pub status: CheckStatus,
	pub published: bool,
	pub raw_record: Option<String>,
	pub mode: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuthVerdict {
	FullyAligned,
	PartiallyAligned,
	Misconfigured,
	Vulnerable,
}

/// The auth-checker response body (`DomainAuthReport`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainAuthReport {
	pub domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub score: u32,
	pub grade: String,
	pub verdict: AuthVerdict,
	pub verdict_label: String,
	pub spf: AuthSpfResult,
	pub dkim: AuthDkimResult,
	pub dmarc: AuthDmarcResult,
	pub mx: AuthMxResult,
	pub bimi: AuthBimiResult,
	pub mta_sts: AuthMtaStsResult,
	pub diagnostics: Vec<AuthDiagnosticCheck>,
}

/// `checkDomainAuth` refused the input (empty after cleaning, or an IP).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidDomain;

impl std::fmt::Display for InvalidDomain {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(INVALID_DOMAIN_MESSAGE)
	}
}

impl std::error::Error for InvalidDomain {}

/// `cleanDomainInput`: lowercase, no scheme, nothing after `/?#`, one
/// trailing dot dropped, IDN to punycode. Unlike `normalize_domain` it keeps
/// `user@` and `:port` (which then fail every lookup, as in TS).
pub fn clean_domain_input(raw: &str) -> String {
	let mut input = js::trim(raw).to_lowercase();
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
	if js::is_ip(&input) {
		return input;
	}
	js::domain_to_ascii_or_input(&input)
}

/// The cleaned domain [`check_domain_auth`] would query, or
/// [`InvalidDomain`]. Lets a route answer bad input before spending any
/// cache, budget or DNS.
pub fn validate_domain(raw: &str) -> Result<String, InvalidDomain> {
	let domain = clean_domain_input(raw);
	if domain.is_empty() || js::is_ip(&domain) {
		Err(InvalidDomain)
	} else {
		Ok(domain)
	}
}

/// Suffix patterns (`/x\.com$/i`) of the MX providers, first match wins.
const MX_PROVIDERS: &[(&str, &[&str])] = &[
	(
		"Google Workspace",
		&["google.com", "googlemail.com", "aspmx.l.google.com"],
	),
	(
		"Microsoft 365 / Outlook",
		&["outlook.com", "microsoft.com", "protection.outlook.com"],
	),
	("Zoho Mail", &["zoho.com", "zoho.eu", "zoho.in"]),
	("Proton Mail", &["protonmail.ch", "proton.me"]),
	("Fastmail", &["messagingengine.com", "fastmail.com"]),
	("Amazon SES", &["amazonses.com"]),
	("Reloop Inbound", &["reloop.email", "reloop.sh"]),
	("Mimecast", &["mimecast.com"]),
	("Proofpoint", &["pphosted.com", "proofpoint.com"]),
	("Mailgun", &["mailgun.org"]),
	("SendGrid", &["sendgrid.net"]),
	("Postmark", &["postmarkapp.com", "wildbit.com"]),
	("iCloud Mail", &["icloud.com", "apple.com"]),
];

/// `detectMxProvider`: the first provider any exchange (in priority order)
/// ends with.
pub fn detect_mx_provider<'a>(
	exchanges: impl IntoIterator<Item = &'a str>,
) -> Option<&'static str> {
	for exchange in exchanges {
		let host = exchange.to_lowercase();
		for (name, suffixes) in MX_PROVIDERS {
			if suffixes.iter().any(|suffix| host.ends_with(suffix)) {
				return Some(name);
			}
		}
	}
	None
}

/// `parseSpfRecord` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSpf {
	pub qualifier: String,
	pub lookup_count: u32,
	pub mechanisms: Vec<String>,
	pub includes: Vec<String>,
	pub ip4: Vec<String>,
	pub ip6: Vec<String>,
	pub warnings: Vec<String>,
}

/// `parseSpfRecord`: counts DNS-lookup mechanisms the way the TS service did
/// (including its quirks: any term starting with `a`, `mx` or `ptr` counts,
/// qualified terms such as `~include:` do not).
pub fn parse_spf_record(spf: &str) -> ParsedSpf {
	let mut parsed = ParsedSpf {
		qualifier: "~all".into(),
		lookup_count: 0,
		mechanisms: Vec::new(),
		includes: Vec::new(),
		ip4: Vec::new(),
		ip6: Vec::new(),
		warnings: Vec::new(),
	};
	for part in js::split_whitespace(spf).skip(1) {
		parsed.mechanisms.push(part.to_string());
		let lower = part.to_lowercase();
		match lower.as_str() {
			"-all" | "~all" | "?all" => parsed.qualifier = lower.clone(),
			"+all" => {
				parsed.qualifier = "+all".into();
				parsed.warnings.push(
					"The '+all' qualifier allows ANY IP on the internet to spoof email for your domain."
						.into(),
				);
			}
			_ => {}
		}
		let rest = |n: usize| part.get(n..).unwrap_or_default().to_string();
		if lower.starts_with("include:") {
			parsed.lookup_count += 1;
			parsed.includes.push(rest(8));
		} else if lower.starts_with('a') || lower.starts_with("mx") {
			parsed.lookup_count += 1;
		} else if lower.starts_with("ptr") {
			parsed.lookup_count += 1;
			parsed.warnings.push(
				"The 'ptr' mechanism is deprecated in RFC 7208 and slows down mail delivery."
					.into(),
			);
		} else if lower.starts_with("exists:") || lower.starts_with("redirect=") {
			parsed.lookup_count += 1;
		} else if lower.starts_with("ip4:") {
			parsed.ip4.push(rest(4));
		} else if lower.starts_with("ip6:") {
			parsed.ip6.push(rest(4));
		}
	}
	if parsed.lookup_count > 10 {
		parsed.warnings.push(format!(
			"SPF contains {} DNS lookup mechanisms, exceeding the RFC 7208 limit of 10 (PermError).",
			parsed.lookup_count
		));
	}
	parsed
}

/// `parseDkimRecord` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDkim {
	pub public_key: Option<String>,
	pub key_length: Option<u32>,
	pub algorithm: String,
	pub warnings: Vec<String>,
}

/// `k=v` pairs split on `;`, as the DKIM and DMARC parsers read them (the
/// last value of a repeated key is what the caller keeps).
fn tag_pairs(record: &str) -> impl Iterator<Item = (String, &str)> {
	record.split(';').filter_map(|pair| {
		let pair = js::trim(pair);
		let eq = pair.find('=')?;
		Some((
			js::trim(&pair[..eq]).to_lowercase(),
			js::trim(&pair[eq + 1..]),
		))
	})
}

/// `parseDkimRecord`: the key length is estimated from the decoded `p=` size.
pub fn parse_dkim_record(raw: &str) -> ParsedDkim {
	let mut public_key: Option<String> = None;
	let mut algorithm = "rsa".to_string();
	for (key, value) in tag_pairs(raw) {
		match key.as_str() {
			"p" => public_key = Some(value.to_string()),
			"k" => algorithm = value.to_lowercase(),
			_ => {}
		}
	}
	let mut warnings = Vec::new();
	let mut key_length = None;
	match public_key.as_deref() {
		Some(key) if !key.is_empty() => {
			let bytes = js::base64_decoded_len(key);
			let length = match bytes {
				256.. => 2048,
				128.. => 1024,
				64.. => 512,
				n => (n * 8) as u32,
			};
			key_length = Some(length);
			if length < 1024 {
				warnings.push(format!(
					"DKIM public key is {length}-bit, which is considered insecure and obsolete."
				));
			} else if length == 1024 {
				warnings.push(
					"1024-bit DKIM key detected. Upgrading to a 2048-bit RSA key is recommended by NIST."
						.into(),
				);
			}
		}
		_ => warnings.push("DKIM record is missing the public key ('p=') tag.".into()),
	}
	ParsedDkim {
		public_key,
		key_length,
		algorithm,
		warnings,
	}
}

/// `parseDmarcRecord` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDmarc {
	pub policy: Option<String>,
	pub subdomain_policy: Option<String>,
	pub percentage: i64,
	pub rua: Vec<String>,
	pub ruf: Vec<String>,
	pub dkim_alignment: String,
	pub spf_alignment: String,
	pub warnings: Vec<String>,
}

pub fn parse_dmarc_record(raw: &str) -> ParsedDmarc {
	let mut parsed = ParsedDmarc {
		policy: None,
		subdomain_policy: None,
		percentage: 100,
		rua: Vec::new(),
		ruf: Vec::new(),
		dkim_alignment: "relaxed (r)".into(),
		spf_alignment: "relaxed (r)".into(),
		warnings: Vec::new(),
	};
	let alignment = |value: &str| {
		if value.to_lowercase() == "s" {
			"strict (s)".to_string()
		} else {
			"relaxed (r)".to_string()
		}
	};
	let addresses = |value: &str| {
		value
			.split(',')
			.map(|v| js::trim(v).to_string())
			.collect::<Vec<_>>()
	};
	for (key, value) in tag_pairs(raw) {
		match key.as_str() {
			"p" => parsed.policy = Some(value.to_lowercase()),
			"sp" => parsed.subdomain_policy = Some(value.to_lowercase()),
			"pct" => {
				// `Number.parseInt(val, 10) || 100`: NaN and 0 become 100.
				parsed.percentage = js::parse_int(value).filter(|n| *n != 0).unwrap_or(100);
				if parsed.percentage < 100 {
					parsed.warnings.push(format!(
						"DMARC policy applies to only {}% of outbound messages.",
						parsed.percentage
					));
				}
			}
			"rua" => parsed.rua.extend(addresses(value)),
			"ruf" => parsed.ruf.extend(addresses(value)),
			"adkim" => parsed.dkim_alignment = alignment(value),
			"aspf" => parsed.spf_alignment = alignment(value),
			_ => {}
		}
	}
	match parsed.policy.as_deref() {
		None | Some("") => parsed
			.warnings
			.push("DMARC record is missing mandatory policy tag ('p=').".into()),
		Some("none") => parsed.warnings.push(
			"DMARC policy is set to 'p=none' (monitoring only). Spoofed messages will still reach inboxes."
				.into(),
		),
		_ => {}
	}
	if parsed.rua.is_empty() {
		parsed.warnings.push(
			"No aggregate reporting address ('rua=') configured. You will not receive DMARC delivery reports."
				.into(),
		);
	}
	parsed
}

/// Each TXT record's strings joined and trimmed (`entry.join("").trim()`),
/// empty records kept.
fn joined(records: &[Vec<String>]) -> Vec<String> {
	records
		.iter()
		.map(|chunks| js::trim(&chunks.concat()).to_string())
		.collect()
}

fn diagnostic(
	id: &str,
	name: &str,
	category: AuthCategory,
	status: CheckStatus,
	message: impl Into<String>,
	details: Option<String>,
) -> AuthDiagnosticCheck {
	AuthDiagnosticCheck {
		id: id.into(),
		name: name.into(),
		category,
		status,
		message: message.into(),
		details,
	}
}

const MX_NAME: &str = "Mail Routing (MX)";
const SPF_NAME: &str = "Sender Policy Framework (SPF)";
const DMARC_NAME: &str = "DMARC Policy Enforcement";
const DKIM_NAME: &str = "DKIM Signature & Key";

fn evaluate_mx(
	lookup: Lookup<MxRecord>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthMxResult {
	let mut result = AuthMxResult {
		status: CheckStatus::Fail,
		published: false,
		provider: None,
		records: Vec::new(),
		warnings: Vec::new(),
	};
	let Lookup::Answer(list) = lookup else {
		// Node rejects NODATA / NXDOMAIN as well as failures: one branch.
		result
			.warnings
			.push("MX lookup returned no records or timed out.".into());
		diagnostics.push(diagnostic(
			"mx-records",
			MX_NAME,
			AuthCategory::Mx,
			CheckStatus::Warn,
			"No active MX records found",
			None,
		));
		return result;
	};
	if list.len() == 1 && (list[0].exchange.is_empty() || list[0].exchange == ".") {
		result.status = CheckStatus::Info;
		result
			.warnings
			.push("Null MX published (RFC 7505). This domain explicitly accepts no email.".into());
		diagnostics.push(diagnostic(
			"mx-records",
			MX_NAME,
			AuthCategory::Mx,
			CheckStatus::Info,
			"Null MX published — domain does not accept email",
			Some("0 .".into()),
		));
		return result;
	}
	let mut sorted: Vec<AuthMxRecord> = list
		.into_iter()
		.map(|mx| AuthMxRecord {
			exchange: mx.exchange,
			priority: mx.priority,
		})
		.collect();
	sorted.sort_by_key(|mx| mx.priority);
	let provider = detect_mx_provider(sorted.iter().map(|mx| mx.exchange.as_str()));
	diagnostics.push(diagnostic(
		"mx-records",
		MX_NAME,
		AuthCategory::Mx,
		CheckStatus::Pass,
		format!(
			"Configured with {} mail exchange server(s){}",
			sorted.len(),
			provider.map(|p| format!(" via {p}")).unwrap_or_default()
		),
		Some(
			sorted
				.iter()
				.map(|m| format!("{} (priority {})", m.exchange, m.priority))
				.collect::<Vec<_>>()
				.join(", "),
		),
	));
	result.status = CheckStatus::Pass;
	result.published = true;
	result.provider = provider.map(str::to_string);
	result.records = sorted;
	result
}

fn evaluate_spf(
	lookup: Lookup<Vec<String>>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthSpfResult {
	let mut result = AuthSpfResult {
		status: CheckStatus::Fail,
		published: false,
		raw_record: None,
		qualifier: None,
		lookup_count: 0,
		mechanisms: Vec::new(),
		includes: Vec::new(),
		ip4: Vec::new(),
		ip6: Vec::new(),
		warnings: Vec::new(),
	};
	let Lookup::Answer(records) = lookup else {
		result
			.warnings
			.push("Failed to query root domain TXT records.".into());
		diagnostics.push(diagnostic(
			"spf-record",
			SPF_NAME,
			AuthCategory::Spf,
			CheckStatus::Fail,
			"Missing SPF record",
			None,
		));
		return result;
	};
	let all_spf: Vec<String> = joined(&records)
		.into_iter()
		.filter(|txt| txt.starts_with("v=spf1"))
		.collect();
	match all_spf.len() {
		0 => {
			result
				.warnings
				.push("No SPF TXT record published for this domain.".into());
			diagnostics.push(diagnostic(
				"spf-record",
				SPF_NAME,
				AuthCategory::Spf,
				CheckStatus::Fail,
				"Missing SPF record — domain can be easily spoofed",
				None,
			));
		}
		1 => {
			let raw = all_spf.into_iter().next().unwrap_or_default();
			let parsed = parse_spf_record(&raw);
			let strict = parsed.qualifier == "-all" || parsed.qualifier == "~all";
			let status = if parsed.lookup_count > 10 {
				CheckStatus::Fail
			} else if strict {
				CheckStatus::Pass
			} else {
				CheckStatus::Warn
			};
			diagnostics.push(diagnostic(
				"spf-record",
				SPF_NAME,
				AuthCategory::Spf,
				status,
				format!(
					"SPF published with {}/10 DNS lookups and '{}' qualifier",
					parsed.lookup_count, parsed.qualifier
				),
				Some(raw.clone()),
			));
			result = AuthSpfResult {
				status,
				published: true,
				raw_record: Some(raw),
				qualifier: Some(parsed.qualifier),
				lookup_count: parsed.lookup_count,
				mechanisms: parsed.mechanisms,
				includes: parsed.includes,
				ip4: parsed.ip4,
				ip6: parsed.ip6,
				warnings: parsed.warnings,
			};
		}
		n => {
			result.published = true;
			result.raw_record = all_spf.first().cloned();
			result.warnings.push(format!(
				"Multiple SPF records found ({n}). RFC 7208 Section 3.2 specifies that multiple SPF records cause a PermError."
			));
			diagnostics.push(diagnostic(
				"spf-record",
				SPF_NAME,
				AuthCategory::Spf,
				CheckStatus::Fail,
				format!("Multiple SPF records found ({n}) — causes PermError"),
				Some(all_spf.join(" | ")),
			));
		}
	}
	result
}

fn evaluate_dmarc(
	domain: &str,
	lookup: Lookup<Vec<String>>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthDmarcResult {
	let mut result = AuthDmarcResult {
		status: CheckStatus::Fail,
		published: false,
		raw_record: None,
		policy: None,
		subdomain_policy: None,
		percentage: None,
		rua: Vec::new(),
		ruf: Vec::new(),
		dkim_alignment: None,
		spf_alignment: None,
		warnings: Vec::new(),
	};
	let Lookup::Answer(records) = lookup else {
		result
			.warnings
			.push(format!("No DMARC record found at _dmarc.{domain}"));
		diagnostics.push(diagnostic(
			"dmarc-record",
			DMARC_NAME,
			AuthCategory::Dmarc,
			CheckStatus::Fail,
			"Missing DMARC record",
			None,
		));
		return result;
	};
	let matches: Vec<String> = joined(&records)
		.into_iter()
		.filter(|txt| txt.to_lowercase().starts_with("v=dmarc1"))
		.collect();
	match matches.len() {
		0 => {
			result
				.warnings
				.push(format!("No DMARC record published at _dmarc.{domain}"));
			diagnostics.push(diagnostic(
				"dmarc-record",
				DMARC_NAME,
				AuthCategory::Dmarc,
				CheckStatus::Fail,
				"Missing DMARC record — receivers will accept unauthorized emails",
				None,
			));
		}
		1 => {
			let raw = matches.into_iter().next().unwrap_or_default();
			let parsed = parse_dmarc_record(&raw);
			let status = match parsed.policy.as_deref() {
				Some("reject" | "quarantine") => CheckStatus::Pass,
				_ => CheckStatus::Warn,
			};
			let policy = parsed
				.policy
				.as_deref()
				.filter(|p| !p.is_empty())
				.unwrap_or("none");
			let reports = parsed
				.rua
				.first()
				.map(|rua| format!(" and reports to {rua}"))
				.unwrap_or_default();
			diagnostics.push(diagnostic(
				"dmarc-record",
				DMARC_NAME,
				AuthCategory::Dmarc,
				status,
				format!("DMARC published with policy 'p={policy}'{reports}"),
				Some(raw.clone()),
			));
			result = AuthDmarcResult {
				status,
				published: true,
				raw_record: Some(raw),
				policy: parsed.policy,
				subdomain_policy: parsed.subdomain_policy,
				percentage: Some(parsed.percentage),
				rua: parsed.rua,
				ruf: parsed.ruf,
				dkim_alignment: Some(parsed.dkim_alignment),
				spf_alignment: Some(parsed.spf_alignment),
				warnings: parsed.warnings,
			};
		}
		_ => {
			result.published = true;
			result.raw_record = matches.first().cloned();
			result
				.warnings
				.push("Multiple DMARC records found. Only one DMARC record is permitted.".into());
			diagnostics.push(diagnostic(
				"dmarc-record",
				DMARC_NAME,
				AuthCategory::Dmarc,
				CheckStatus::Fail,
				"Multiple DMARC records found — invalid configuration",
				None,
			));
		}
	}
	result
}

/// The selectors to try: the caller's (trimmed, lowercased) or the common
/// list. `selector` is the raw override; empty means none (JS truthiness).
pub fn selectors_to_try(selector: Option<&str>) -> Vec<String> {
	match selector.filter(|s| !s.is_empty()) {
		Some(s) => vec![js::trim(s).to_lowercase()],
		None => COMMON_DKIM_SELECTORS
			.iter()
			.map(|s| s.to_string())
			.collect(),
	}
}

/// Tries every selector concurrently (each with its own 1.2 s deadline) and
/// keeps the first one, in list order, that publishes a key-looking record.
async fn find_dkim<D: AuthDns>(
	dns: &D,
	domain: &str,
	selectors: &[String],
) -> Option<(String, String)> {
	let lookups = selectors
		.iter()
		.map(|selector| {
			let name = format!("{selector}._domainkey.{domain}");
			async move {
				let Lookup::Answer(records) = dns.txt(&name, DKIM_TIMEOUT).await else {
					return None;
				};
				joined(&records).into_iter().find(|txt| {
					let lower = txt.to_lowercase();
					lower.contains("p=") || lower.contains("v=dkim1")
				})
			}
		})
		.collect();
	first_in_order(lookups)
		.await
		.map(|(index, record)| (selectors[index].clone(), record))
}

fn evaluate_dkim(
	domain: &str,
	selector_override: Option<&str>,
	tested: Vec<String>,
	found: Option<(String, String)>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthDkimResult {
	let override_given = selector_override.filter(|s| !s.is_empty());
	if let Some((selector, raw)) = found {
		let parsed = parse_dkim_record(&raw);
		let has_key = parsed.public_key.as_deref().is_some_and(|k| !k.is_empty());
		let status = if parsed.key_length.is_some_and(|n| n >= 2048) || has_key {
			CheckStatus::Pass
		} else {
			CheckStatus::Warn
		};
		let bits = parsed
			.key_length
			.filter(|n| *n != 0)
			.map(|n| format!("{n}-bit "))
			.unwrap_or_default();
		let algorithm = if parsed.algorithm.is_empty() {
			"RSA".to_string()
		} else {
			parsed.algorithm.to_uppercase()
		};
		diagnostics.push(diagnostic(
			"dkim-record",
			DKIM_NAME,
			AuthCategory::Dkim,
			status,
			format!("Found DKIM key for selector '{selector}' ({bits}{algorithm})"),
			Some(format!("{selector}._domainkey.{domain}")),
		));
		return AuthDkimResult {
			status,
			published: true,
			selector: Some(selector),
			raw_record: Some(raw),
			public_key: parsed.public_key,
			key_length: parsed.key_length,
			algorithm: Some(parsed.algorithm),
			tested_selectors: tested,
			warnings: parsed.warnings,
		};
	}
	let mut result = AuthDkimResult {
		status: CheckStatus::Info,
		published: false,
		selector: override_given.map(str::to_string),
		raw_record: None,
		public_key: None,
		key_length: None,
		algorithm: None,
		tested_selectors: tested,
		warnings: Vec::new(),
	};
	if let Some(selector) = override_given {
		result.status = CheckStatus::Fail;
		result.warnings.push(format!(
			"No DKIM public key found for selector '{selector}' at {selector}._domainkey.{domain}"
		));
		diagnostics.push(diagnostic(
			"dkim-record",
			DKIM_NAME,
			AuthCategory::Dkim,
			CheckStatus::Fail,
			format!("No DKIM record at {selector}._domainkey.{domain}"),
			None,
		));
	} else {
		result.warnings.push(
			"No DKIM public key found on standard selectors (s1, google, default, k1). Try entering your specific selector."
				.into(),
		);
		diagnostics.push(diagnostic(
			"dkim-record",
			DKIM_NAME,
			AuthCategory::Dkim,
			CheckStatus::Info,
			"No standard DKIM selector detected — enter your custom selector above to verify",
			None,
		));
	}
	result
}

fn evaluate_bimi(
	lookup: Lookup<Vec<String>>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthBimiResult {
	let record = match lookup {
		Lookup::Answer(records) => joined(&records)
			.into_iter()
			.find(|txt| txt.to_lowercase().starts_with("v=bimi1")),
		_ => None,
	};
	let Some(record) = record else {
		return AuthBimiResult {
			status: CheckStatus::Info,
			published: false,
			raw_record: None,
			svg_url: None,
			vmc_url: None,
		};
	};
	let tag =
		|name: &str| js::match_after(&record, name, |c| c == ';').map(|v| js::trim(v).to_string());
	let svg_url = tag("l=");
	let vmc_url = tag("a=");
	diagnostics.push(diagnostic(
		"bimi-record",
		"Brand Indicators (BIMI)",
		AuthCategory::Security,
		CheckStatus::Pass,
		"BIMI record published — avatar logo displayed in supporting inboxes",
		svg_url.clone().filter(|url| !url.is_empty()),
	));
	AuthBimiResult {
		status: CheckStatus::Pass,
		published: true,
		raw_record: Some(record),
		svg_url,
		vmc_url,
	}
}

fn evaluate_mta_sts(
	lookup: Lookup<Vec<String>>,
	diagnostics: &mut Vec<AuthDiagnosticCheck>,
) -> AuthMtaStsResult {
	let record = match lookup {
		Lookup::Answer(records) => joined(&records)
			.into_iter()
			.find(|txt| txt.to_lowercase().starts_with("v=stsv1")),
		_ => None,
	};
	let Some(record) = record else {
		return AuthMtaStsResult {
			status: CheckStatus::Info,
			published: false,
			raw_record: None,
			mode: None,
		};
	};
	diagnostics.push(diagnostic(
		"mta-sts",
		"Mail Transport Security (MTA-STS)",
		AuthCategory::Security,
		CheckStatus::Pass,
		"MTA-STS policy record published for encrypted TLS transmission",
		None,
	));
	AuthMtaStsResult {
		status: CheckStatus::Pass,
		published: true,
		raw_record: Some(record),
		mode: Some("enforce".into()),
	}
}

/// Score (0-100), grade, verdict and label, exactly as TS computed them.
pub fn score_report(
	spf: &AuthSpfResult,
	dmarc: &AuthDmarcResult,
	dkim: &AuthDkimResult,
	mx: &AuthMxResult,
	selector_given: bool,
) -> (u32, &'static str, AuthVerdict, &'static str) {
	let mut score = 0;
	if spf.published {
		score += match spf.status {
			CheckStatus::Pass => 30,
			CheckStatus::Warn => 20,
			CheckStatus::Fail => 5,
			CheckStatus::Info => 0,
		};
	}
	if dmarc.published {
		score += match dmarc.policy.as_deref() {
			Some("reject") => 40,
			Some("quarantine") => 30,
			Some("none") => 15,
			_ => 0,
		};
	}
	if dkim.published && dkim.status == CheckStatus::Pass {
		score += 20;
	} else if !selector_given && !dkim.published {
		// Neutral partial credit when the selector is unknown.
		score += 10;
	}
	if mx.published && mx.status == CheckStatus::Pass {
		score += 10;
	}
	let (grade, verdict, label) = match score {
		90.. => ("A+", AuthVerdict::FullyAligned, "Fully Protected & Aligned"),
		80.. => (
			"A",
			AuthVerdict::FullyAligned,
			"Protected — Strong Auth Alignment",
		),
		65.. => (
			"B",
			AuthVerdict::PartiallyAligned,
			"Partially Protected (Action Recommended)",
		),
		45.. => (
			"C",
			AuthVerdict::Misconfigured,
			"Misconfigured — Policy Gaps Detected",
		),
		25.. => (
			"D",
			AuthVerdict::Vulnerable,
			"High Risk — Weak or Missing Authentication",
		),
		_ => ("F", AuthVerdict::Vulnerable, "Vulnerable to Email Spoofing"),
	};
	(score, grade, verdict, label)
}

/// `checkDomainAuth`: MX, SPF, DMARC, DKIM (`selector`, or the 12 common
/// selectors), BIMI and MTA-STS for `raw_domain`.
///
/// At most 5 + 12 TXT/MX queries, all through `dns` (public resolvers in
/// production), each with its own deadline; the whole call is bounded by
/// the slowest deadline (2.5 s) plus resolver queueing. Never follows
/// includes and never resolves addresses, so nothing private can leak.
pub async fn check_domain_auth<D: AuthDns>(
	dns: &D,
	raw_domain: &str,
	selector: Option<&str>,
) -> Result<DomainAuthReport, InvalidDomain> {
	let domain = validate_domain(raw_domain)?;
	let start = Instant::now();
	let selectors = selectors_to_try(selector);

	let dmarc_name = format!("_dmarc.{domain}");
	let bimi_name = format!("default._bimi.{domain}");
	let sts_name = format!("_mta-sts.{domain}");
	let (mx, spf, dmarc, dkim, bimi, sts) = tokio::join!(
		dns.mx(&domain, DEFAULT_TIMEOUT),
		dns.txt(&domain, DEFAULT_TIMEOUT),
		dns.txt(&dmarc_name, DEFAULT_TIMEOUT),
		find_dkim(dns, &domain, &selectors),
		dns.txt(&bimi_name, BONUS_TIMEOUT),
		dns.txt(&sts_name, BONUS_TIMEOUT),
	);

	let mut diagnostics = Vec::new();
	let mx = evaluate_mx(mx, &mut diagnostics);
	let spf = evaluate_spf(spf, &mut diagnostics);
	let dmarc = evaluate_dmarc(&domain, dmarc, &mut diagnostics);
	let dkim = evaluate_dkim(&domain, selector, selectors, dkim, &mut diagnostics);
	let bimi = evaluate_bimi(bimi, &mut diagnostics);
	let mta_sts = evaluate_mta_sts(sts, &mut diagnostics);

	let selector_given = selector.is_some_and(|s| !s.is_empty());
	let (score, grade, verdict, verdict_label) =
		score_report(&spf, &dmarc, &dkim, &mx, selector_given);
	Ok(DomainAuthReport {
		domain,
		resolved_at: js::iso_now(),
		response_time_ms: start.elapsed().as_millis() as u64,
		score,
		grade: grade.into(),
		verdict,
		verdict_label: verdict_label.into(),
		spf,
		dkim,
		dmarc,
		mx,
		bimi,
		mta_sts,
		diagnostics,
	})
}
