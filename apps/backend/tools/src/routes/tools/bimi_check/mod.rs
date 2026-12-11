//! `bimi-check`: the BIMI assertion record (own name, then the
//! organizational domain), DMARC enforcement (walking up to 8 parents), and
//! the logo itself (fetched through the pinned client, SVG Tiny PS
//! heuristics). Port of `routes/tools/bimi-check`. Not cached.

pub mod fetch;
pub mod parse;
pub mod svg;

use std::{collections::HashMap, future::Future, time::Duration};

use axum::{
	Json,
	body::Bytes,
	extract::{Query, State, rejection::QueryRejection},
};
use reloop_dns::{
	DnsResolver, Lookup,
	name::{is_plausible_domain, normalize_domain},
	txt::find_records_by_prefix,
};
use reloop_service::{ApiResult, error::ApiErrorBody};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use self::{
	fetch::Transport,
	parse::{BimiCheckItem, CheckStatus},
};
use crate::{
	errors,
	routes::tools::{
		lookalike_watch::psl,
		spam_check::request::{self, Input},
	},
	state::AppState,
};

const TXT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DMARC_WALK: usize = 8;

/// `bimiCheckBody`.
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct BimiCheckBody {
	/// Domain to look up default._bimi and _dmarc for.
	#[schema(min_length = 1, max_length = 255, example = "paypal.com")]
	domain: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct LogoIssue {
	pub status: CheckStatus,
	pub detail: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogoInspection {
	pub fetched: bool,
	pub content_type: Option<String>,
	pub tiny_ps_ok: Option<bool>,
	pub issues: Vec<LogoIssue>,
}

impl LogoInspection {
	fn none() -> Self {
		Self {
			fetched: false,
			content_type: None,
			tiny_ps_ok: None,
			issues: Vec::new(),
		}
	}
}

/// `bimiCheckResponse`, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BimiCheckResult {
	pub domain: String,
	pub query_name: String,
	pub verdict: CheckStatus,
	pub bimi_record: Option<String>,
	pub logo_url: Option<String>,
	pub authority_url: Option<String>,
	pub dmarc_record: Option<String>,
	pub dmarc_policy: Option<String>,
	pub dmarc_pct: Option<i64>,
	pub dmarc_enforced: bool,
	pub logo: LogoInspection,
	pub checks: Vec<BimiCheckItem>,
	pub recommendations: Vec<String>,
}

/// TXT and existence lookups (public resolver, 2 s each, as in TS).
pub trait BimiDns: Sync {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send;
	fn domain_exists(&self, domain: &str) -> impl Future<Output = Option<bool>> + Send;
}

impl BimiDns for DnsResolver {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		DnsResolver::txt(self, name)
	}

	fn domain_exists(&self, domain: &str) -> impl Future<Output = Option<bool>> + Send {
		DnsResolver::domain_exists(self, domain)
	}
}

/// `lookupTxtResult` with one retry: `(records, failed)`. NXDOMAIN and
/// NODATA are answers; anything else (NOTIMP included) is a failure.
async fn lookup_with_retry<D: BimiDns>(dns: &D, name: &str) -> (Vec<String>, bool) {
	let mut outcome = dns.txt(name).await;
	if outcome.failed() {
		outcome = dns.txt(name).await;
	}
	let failed = outcome.failed();
	(outcome.records(), failed)
}

fn matching(records: &[String], prefix: &str) -> Vec<String> {
	find_records_by_prefix(records, prefix)
		.into_iter()
		.cloned()
		.collect()
}

struct DmarcDiscovery {
	records: Vec<String>,
	at: String,
	inherited: bool,
	failed: bool,
}

/// `discoverDmarc`: `_dmarc.<domain>`, then its parents (at most 8 names).
async fn discover_dmarc<D: BimiDns>(dns: &D, domain: &str) -> DmarcDiscovery {
	let mut current = Some(domain.to_string());
	let mut failed = false;
	for _ in 0..MAX_DMARC_WALK {
		let Some(name) = current.take() else {
			break;
		};
		let (records, lookup_failed) = lookup_with_retry(dns, &format!("_dmarc.{name}")).await;
		failed |= lookup_failed;
		let matches = matching(&records, "v=dmarc1");
		if !matches.is_empty() {
			return DmarcDiscovery {
				records: matches,
				inherited: name != domain,
				at: name,
				failed: false,
			};
		}
		let labels: Vec<&str> = name.split('.').collect();
		current = (labels.len() > 2).then(|| labels[1..].join("."));
	}
	DmarcDiscovery {
		records: Vec::new(),
		at: domain.to_string(),
		inherited: false,
		failed,
	}
}

struct BimiDiscovery {
	records: Vec<String>,
	query_name: String,
	inherited: bool,
}

/// `discoverBimi`: `default._bimi.<domain>`, else the organizational
/// domain's. A failed lookup is a 503, not "no record".
async fn discover_bimi<D: BimiDns>(dns: &D, domain: &str) -> ApiResult<BimiDiscovery> {
	let query_name = format!("default._bimi.{domain}");
	let (records, failed) = lookup_with_retry(dns, &query_name).await;
	if failed {
		return Err(errors::bimi_lookup_failed());
	}
	let own = matching(&records, "v=bimi1");
	let org = psl::registrable_domain(domain);
	let Some(org) = org.filter(|org| own.is_empty() && org != domain) else {
		return Ok(BimiDiscovery {
			records: own,
			query_name,
			inherited: false,
		});
	};
	let org_query_name = format!("default._bimi.{org}");
	let (records, failed) = lookup_with_retry(dns, &org_query_name).await;
	if failed {
		return Err(errors::bimi_lookup_failed());
	}
	let inherited = matching(&records, "v=bimi1");
	if inherited.is_empty() {
		return Ok(BimiDiscovery {
			records: Vec::new(),
			query_name,
			inherited: false,
		});
	}
	Ok(BimiDiscovery {
		records: inherited,
		query_name: org_query_name,
		inherited: true,
	})
}

fn recommendations(checks: &[BimiCheckItem]) -> Vec<String> {
	let mut lines: Vec<String> = Vec::new();
	for check in checks {
		if check.status != CheckStatus::Pass
			&& let Some(fix) = check.fix.as_ref().filter(|f| !f.is_empty())
			&& !lines.contains(fix)
		{
			lines.push(fix.clone());
		}
	}
	if lines.is_empty() {
		lines.push("BIMI looks ready. Mailbox providers that support BIMI may show the logo on authenticated mail.".into());
	}
	lines
}

/// `inspectLogo`.
async fn inspect_logo<T: Transport>(transport: &T, url: &str) -> LogoInspection {
	let fetched = fetch::fetch_https_text(transport, url).await;
	let content_type = (!fetched.content_type.is_empty()).then(|| fetched.content_type.clone());
	if !fetched.ok {
		return LogoInspection {
			fetched: false,
			content_type,
			tiny_ps_ok: None,
			issues: vec![LogoIssue {
				status: CheckStatus::Warn,
				detail: fetched
					.error
					.filter(|e| !e.is_empty())
					.unwrap_or_else(|| "Could not fetch the BIMI logo.".into()),
				fix: Some(
					"Confirm the l= URL is publicly reachable over HTTPS and returns an SVG."
						.into(),
				),
			}],
		};
	}
	let mut issues = Vec::new();
	if !matches!(
		fetched.content_type.as_str(),
		"" | "image/svg+xml" | "text/xml" | "application/xml"
	) {
		issues.push(LogoIssue {
			status: CheckStatus::Warn,
			detail: format!(
				"Logo Content-Type is \"{}\"; expected image/svg+xml.",
				fetched.content_type
			),
			fix: Some("Serve the logo with Content-Type: image/svg+xml.".into()),
		});
	}
	let svg = svg::inspect(&fetched.body);
	issues.extend(svg.issues.into_iter().map(|issue| LogoIssue {
		status: issue.status,
		detail: issue.detail,
		fix: issue.fix.map(str::to_string),
	}));
	LogoInspection {
		fetched: true,
		content_type,
		tiny_ps_ok: Some(svg.ok),
		issues,
	}
}

fn item(id: &str, label: &str, status: CheckStatus, detail: String) -> BimiCheckItem {
	BimiCheckItem {
		id: id.into(),
		label: label.into(),
		status,
		detail,
		record: None,
		fix: None,
	}
}

/// `checkBimiController` for a validated, normalized domain.
/// `transport` is `None` to skip the logo fetch (TS `fetchLogo: false`).
pub async fn check<D: BimiDns, T: Transport>(
	dns: &D,
	transport: Option<&T>,
	domain: &str,
) -> ApiResult<BimiCheckResult> {
	let (bimi, dmarc_found) = tokio::join!(discover_bimi(dns, domain), discover_dmarc(dns, domain));
	let bimi = bimi?;

	// No record anywhere could mean a typo'd domain; only then ask.
	if bimi.records.is_empty()
		&& dmarc_found.records.is_empty()
		&& dns.domain_exists(domain).await == Some(false)
	{
		return Err(errors::bimi_domain_not_found(domain));
	}

	let bimi_raw = bimi.records.first().cloned();
	let dmarc_raw = (dmarc_found.records.len() == 1).then(|| dmarc_found.records[0].clone());
	let dmarc = parse::evaluate_dmarc(dmarc_raw.as_deref(), dmarc_found.inherited);
	let query_name = &bimi.query_name;
	let mut checks = Vec::new();

	if bimi.records.len() > 1 {
		let mut row = item(
			"duplicate-bimi",
			"Single BIMI record",
			CheckStatus::Fail,
			format!(
				"Found {} BIMI TXT records at {query_name}. Only one is valid.",
				bimi.records.len()
			),
		);
		row.fix = Some(
			"Delete extra default._bimi TXT records so a single v=BIMI1 record remains.".into(),
		);
		checks.push(row);
	}

	let parsed = bimi_raw.as_deref().map(parse::parse_bimi);
	let mut logo_url = parsed
		.as_ref()
		.and_then(|p| p.logo_url.clone())
		.filter(|u| !u.is_empty());
	let authority_url = parsed
		.as_ref()
		.and_then(|p| p.authority_url.clone())
		.filter(|u| !u.is_empty());

	match &parsed {
		None => {
			let org = psl::registrable_domain(domain).filter(|org| org != domain);
			let mut row = item(
				"bimi-present",
				"BIMI TXT",
				CheckStatus::Fail,
				match &org {
					Some(org) => {
						format!("No BIMI record at {query_name} or default._bimi.{org}.")
					}
					None => format!("No BIMI record at {query_name}."),
				},
			);
			row.fix = Some(format!(
				"Publish a TXT record at {query_name} with v=BIMI1; l=https://…/logo.svg"
			));
			checks.push(row);
		}
		Some(parsed) => {
			let mut row = item(
				"bimi-present",
				"BIMI TXT",
				CheckStatus::Pass,
				if bimi.inherited {
					format!(
						"No record at default._bimi.{domain}, so inboxes use the one at {query_name}."
					)
				} else {
					format!("Found BIMI record at {query_name}.")
				},
			);
			row.record = Some(parsed.raw.clone());
			checks.push(row);

			let version = parsed.version.clone().unwrap_or_default();
			let version_ok = version.to_uppercase() == "BIMI1";
			let mut row = item(
				"bimi-version",
				"v=BIMI1",
				if version_ok {
					CheckStatus::Pass
				} else {
					CheckStatus::Fail
				},
				if version_ok {
					"Version tag is BIMI1.".into()
				} else {
					format!(
						"Version tag is \"{}\"; expected v=BIMI1.",
						if version.is_empty() {
							"missing"
						} else {
							&version
						}
					)
				},
			);
			row.fix = (!version_ok).then(|| "Start the record with v=BIMI1;".into());
			checks.push(row);

			if parsed.is_decline {
				logo_url = Some(String::new());
				let mut row = item(
					"bimi-logo",
					"Logo URL (l=)",
					CheckStatus::Warn,
					"l= is empty. That is a valid BIMI assertion that asks receivers not to show a logo.".into(),
				);
				row.fix = Some("Set l= to an HTTPS SVG Tiny PS logo if you want the brand mark in supporting inboxes.".into());
				checks.push(row);
			} else {
				let logo = parse::https_url_issue(parsed.logo_url.as_deref(), "logo");
				let mut row = item(
					"bimi-logo",
					"Logo URL (l=)",
					if logo.ok {
						CheckStatus::Pass
					} else {
						CheckStatus::Fail
					},
					match parsed.logo_url.as_deref().filter(|u| !u.is_empty()) {
						Some(url) => format!("{} {url}", logo.detail),
						None => logo.detail,
					},
				);
				row.fix = logo.fix;
				checks.push(row);
			}

			match parsed.authority_url.as_deref().filter(|u| !u.is_empty()) {
				Some(url) => {
					let auth = parse::https_url_issue(Some(url), "authority certificate");
					let mut row = item(
						"bimi-authority",
						"VMC / CMC (a=)",
						if auth.ok {
							CheckStatus::Pass
						} else {
							CheckStatus::Fail
						},
						format!("{} {url}", auth.detail),
					);
					row.fix = auth.fix;
					checks.push(row);
				}
				None => {
					let mut row = item(
						"bimi-authority",
						"VMC / CMC (a=)",
						CheckStatus::Warn,
						"No a= certificate URL. Gmail and some other providers require a Verified Mark Certificate before they show the logo.".into(),
					);
					row.fix = Some("Add a=https://…/vmc.pem after you obtain a VMC or CMC from a BIMI certificate authority.".into());
					checks.push(row);
				}
			}
		}
	}

	let mut row = item(
		"dmarc",
		"DMARC enforcement",
		CheckStatus::Fail,
		String::new(),
	);
	if dmarc_found.records.len() > 1 {
		row.detail = format!(
			"Found {} DMARC TXT records at _dmarc.{}. Multiple DMARC records must be discarded.",
			dmarc_found.records.len(),
			dmarc_found.at
		);
		row.fix = Some("Keep a single v=DMARC1 TXT record at that name.".into());
	} else if !dmarc.present && dmarc_found.failed {
		row.status = CheckStatus::Warn;
		row.detail = format!(
			"The DNS lookup for _dmarc.{domain} did not answer, so DMARC could not be checked."
		);
		row.fix = Some("Run the check again in a moment.".into());
	} else if !dmarc.present {
		row.detail = format!(
			"No DMARC record at _dmarc.{domain} or a parent domain. BIMI requires DMARC at enforcement."
		);
		row.fix = Some(format!(
			"Publish _dmarc.{domain} with v=DMARC1; p=quarantine or p=reject and pct=100 (or omit pct)."
		));
	} else if !dmarc.enforced {
		row.detail = format!(
			"DMARC is present but not at BIMI enforcement (p={}, pct={}). BIMI needs p=quarantine or p=reject with pct=100.",
			dmarc.policy.as_deref().unwrap_or("missing"),
			dmarc.pct.map_or("invalid".to_string(), |p| p.to_string())
		);
		row.record = dmarc.record.clone().filter(|r| !r.is_empty());
		row.fix = Some("Raise p= to quarantine or reject and set pct=100 (or remove pct so it defaults to 100).".into());
	} else {
		row.status = CheckStatus::Pass;
		row.detail = format!(
			"DMARC is at enforcement (p={}, pct={}).",
			dmarc.policy.as_deref().unwrap_or(""),
			dmarc.pct.unwrap_or(100)
		);
		row.record = dmarc.record.clone().filter(|r| !r.is_empty());
	}
	checks.push(row);

	let mut logo = LogoInspection::none();
	if let Some(transport) = transport
		&& let Some(parsed) = &parsed
		&& let Some(url) = parsed.logo_url.as_deref().filter(|u| !u.is_empty())
		&& !parsed.is_decline
		&& parse::https_url_issue(Some(url), "logo").ok
	{
		logo = inspect_logo(transport, url).await;
		for issue in &logo.issues {
			let mut row = item(
				&format!("logo-{}", checks.len()),
				"Logo file",
				issue.status,
				issue.detail.clone(),
			);
			row.fix = issue.fix.clone();
			checks.push(row);
		}
	}

	Ok(BimiCheckResult {
		domain: domain.to_string(),
		query_name: bimi.query_name.clone(),
		verdict: parse::overall_verdict(&checks),
		bimi_record: bimi_raw,
		logo_url,
		authority_url,
		dmarc_record: dmarc.record,
		dmarc_policy: dmarc.policy,
		dmarc_pct: dmarc.pct,
		dmarc_enforced: dmarc.enforced,
		logo,
		recommendations: recommendations(&checks),
		checks,
	})
}

/// Normalizes and validates the input (no DNS before this passes).
pub fn validate(raw: &str) -> ApiResult<String> {
	let domain = normalize_domain(raw);
	if domain.is_empty() {
		return Err(errors::bimi_empty_input());
	}
	if !is_plausible_domain(&domain) {
		return Err(errors::bimi_invalid_domain());
	}
	Ok(domain)
}

async fn run(state: &AppState, input: &Input) -> ApiResult<Json<BimiCheckResult>> {
	let domain = validate(&input.required("domain", 1, 255)?)?;
	let dns = state.dns.with_deadline(TXT_TIMEOUT);
	let result = check(&dns, Some(state.http), &domain).await?;
	tracing::info!(
		domain = %result.domain,
		verdict = ?result.verdict,
		dmarc_enforced = result.dmarc_enforced,
		"Looked up BIMI and DMARC"
	);
	Ok(Json(result))
}

/// BIMI check
///
/// Looks up default._bimi.{domain} TXT, validates v=BIMI1 / l= / a=, and checks that DMARC is at enforcement (p=quarantine or p=reject, pct=100). Optionally fetches the logo over HTTPS and applies SVG Tiny PS heuristics. Public and rate limited per IP.
#[utoipa::path(post, path = "/v1/bimi-check", tag = "Tools",
	request_body = BimiCheckBody,
	responses(
		(status = 200, description = "BIMI and DMARC checks", body = BimiCheckResult),
		(status = 400, description = "Empty or invalid domain", body = ApiErrorBody),
		(status = 404, description = "The domain does not exist", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "The BIMI lookup failed", body = ApiErrorBody),
	))]
pub async fn post(State(state): State<AppState>, body: Bytes) -> ApiResult<Json<BimiCheckResult>> {
	run(&state, &request::body(&body)?).await
}

/// `GET /v1/bimi-check` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<BimiCheckResult>> {
	run(&state, &request::query(query)?).await
}

#[cfg(test)]
mod tests;
