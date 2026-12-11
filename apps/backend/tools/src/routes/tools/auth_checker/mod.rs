//! `auth-checker`: SPF / DKIM / DMARC / MX / BIMI / MTA-STS check
//! (`routes/tools/auth-checker`).
//!
//! The evaluation lives in [`service`] and is the reusable API: spoof-checker,
//! who-sends and domain-reputation call [`check_domain_auth`] with
//! `&state.dns` (or any [`AuthDns`]) and read the typed [`DomainAuthReport`].
//!
//! Route contract: STANDARD tier, 16 KB body, `{domain ≤255, selector? ≤100}`,
//! cached as `auth-checker` for 60 s (StatusEnvelope) under
//! `"<domain>|<selector>"`, 25 DNS-budget units per miss.

pub mod dns;
pub(crate) mod input;
pub(crate) mod js;
pub mod service;

#[cfg(test)]
pub(crate) mod tests;

use std::collections::HashMap;

use axum::{
	Json,
	body::Bytes,
	extract::{
		Query, State,
		rejection::{BytesRejection, QueryRejection},
	},
};
use reloop_service::{ApiError, ApiResult, error::ApiErrorBody};
use serde::Deserialize;
use utoipa::ToSchema;

// The reusable API (spoof-checker, who-sends, domain-reputation).
#[allow(unused_imports)]
pub use dns::AuthDns;
#[allow(unused_imports)]
pub use service::{
	AuthBimiResult, AuthCategory, AuthDiagnosticCheck, AuthDkimResult, AuthDmarcResult,
	AuthMtaStsResult, AuthMxRecord, AuthMxResult, AuthSpfResult, AuthVerdict, CheckStatus,
	DomainAuthReport, InvalidDomain, ParsedDkim, ParsedDmarc, ParsedSpf, check_domain_auth,
	clean_domain_input, detect_mx_provider, parse_dkim_record, parse_dmarc_record,
	parse_spf_record, validate_domain,
};

use self::input::{StringRule, body_strings, query_strings};
use crate::{
	config::limits::dns_cost,
	fanout::{CacheShape, FanoutSpec},
	state::AppState,
};

const LINK: &str = "https://reloop.sh/tools/auth-checker";

const SPEC: FanoutSpec = FanoutSpec {
	tool: "auth-checker",
	ttl_seconds: 60,
	dns_cost: dns_cost::AUTH_CHECKER,
	shape: CacheShape::StatusEnvelope,
};

const BODY_RULES: [StringRule; 2] = [
	StringRule::required("domain", 1, 255),
	StringRule::optional("selector", 0, 100),
];

const QUERY_RULES: [StringRule; 2] = [
	StringRule::optional("domain", 1, 255),
	StringRule::optional("selector", 0, 100),
];

/// `POST /v1/auth-checker` body (`authCheckerBody`).
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct AuthCheckerBody {
	/// The sending domain name to check email authentication for.
	#[schema(min_length = 1, max_length = 255, example = "stripe.com")]
	pub domain: String,
	/// Optional DKIM selector (e.g. s1, google, default, k1).
	#[schema(max_length = 100, example = "s1")]
	pub selector: Option<String>,
}

fn domain_required() -> ApiError {
	ApiError::new(400, "Domain parameter is required.")
		.why("Email authentication records require a sending domain name (e.g. stripe.com).")
		.fix("Provide a valid root or sending domain name.")
		.link(LINK)
}

fn invalid_domain() -> ApiError {
	ApiError::new(400, service::INVALID_DOMAIN_MESSAGE)
		.why("Domain could not be resolved or input is invalid.")
		.fix("Check that the domain is spelled correctly without extra protocols or paths.")
		.link(LINK)
}

/// `authCheckerController`'s input checks: the trimmed domain, or the 400
/// it answered. Runs before any cache read, budget charge or DNS query (TS
/// charged the budget first for invalid domains; the answer is the same).
fn precheck(domain: &str) -> ApiResult<&str> {
	let raw = js::trim(domain);
	if raw.is_empty() {
		return Err(domain_required());
	}
	validate_domain(raw).map_err(|_| invalid_domain())?;
	Ok(raw)
}

/// `authCheckerController` without the route cache.
pub(crate) async fn controller<D: AuthDns>(
	dns: &D,
	domain: &str,
	selector: Option<&str>,
) -> ApiResult<DomainAuthReport> {
	let raw = precheck(domain)?;
	check_domain_auth(dns, raw, selector)
		.await
		.map_err(|_| invalid_domain())
}

async fn run(
	state: &AppState,
	domain: Option<String>,
	selector: Option<String>,
) -> ApiResult<Json<DomainAuthReport>> {
	let domain = domain.unwrap_or_default();
	precheck(&domain)?;
	let input = format!("{domain}|{}", selector.as_deref().unwrap_or_default());
	let report = state
		.fanout
		.run(SPEC, &input, || {
			controller(&state.dns, &domain, selector.as_deref())
		})
		.await?;
	tracing::info!(domain = %report.domain, score = report.score, grade = %report.grade, "auth-checker");
	Ok(Json(report))
}

/// SPF / DKIM / DMARC check
///
/// Audit sending domain authentication records against RFC standards. Evaluates SPF mechanism limits, DKIM cryptographic public keys, DMARC alignment policies, and MX server reachability.
#[utoipa::path(post, path = "/v1/auth-checker", tag = "Tools",
	request_body = AuthCheckerBody,
	responses(
		(status = 200, description = "Authentication report", body = DomainAuthReport),
		(status = 400, description = "Missing or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Body does not match the schema", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "Global DNS budget spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<DomainAuthReport>> {
	let mut fields = body_strings(body, &BODY_RULES)?.into_iter();
	let (domain, selector) = (fields.next().flatten(), fields.next().flatten());
	run(&state, domain, selector).await
}

/// `GET /v1/auth-checker` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<DomainAuthReport>> {
	let mut fields = query_strings(query, &QUERY_RULES)?.into_iter();
	let (domain, selector) = (fields.next().flatten(), fields.next().flatten());
	run(&state, domain, selector).await
}
