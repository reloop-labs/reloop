//! `spoof-checker`: can attackers send mail as this domain
//! (`routes/tools/spoof-checker`). Reuses the auth-checker evaluation.
//!
//! Route contract: STANDARD tier, 16 KB body, `{domain ≤255}`, cached as
//! `spoof-checker` for 60 s (StatusEnvelope) under the raw domain, 25
//! DNS-budget units per miss.

pub mod service;

#[cfg(test)]
mod tests;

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

use self::service::{SpoofCheckResult, SpoofInputError, check_domain_spoofability, spoof_domain};
use crate::{
	config::limits::dns_cost,
	fanout::{CacheShape, FanoutSpec},
	routes::tools::auth_checker::{
		AuthDns,
		input::{StringRule, body_strings, query_strings},
		js,
	},
	state::AppState,
};

const LINK: &str = "https://reloop.sh/tools/spoof-checker";

const SPEC: FanoutSpec = FanoutSpec {
	tool: "spoof-checker",
	ttl_seconds: 60,
	dns_cost: dns_cost::AUTH_CHECKER,
	shape: CacheShape::StatusEnvelope,
};

const BODY_RULES: [StringRule; 1] = [StringRule::required("domain", 1, 255)];
const QUERY_RULES: [StringRule; 1] = [StringRule::optional("domain", 1, 255)];

/// `POST /v1/spoof-checker` body (`spoofCheckerBody`).
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct SpoofCheckerBody {
	/// The sending domain name or URL to check spoofability for.
	#[schema(min_length = 1, max_length = 255, example = "stripe.com")]
	pub domain: String,
}

fn domain_required() -> ApiError {
	ApiError::new(400, "Domain parameter is required.")
		.why("Checking spoofability requires a valid domain name (e.g. stripe.com).")
		.fix("Provide a root domain or URL to analyze.")
		.link(LINK)
}

fn invalid(error: SpoofInputError) -> ApiError {
	ApiError::new(400, error.message())
		.why("Domain could not be resolved or input is invalid.")
		.fix("Check that the domain is spelled correctly without special characters.")
		.link(LINK)
}

/// The controller's input checks: the trimmed domain, or the 400 it
/// answered. Runs before any cache read, budget charge or DNS query (TS
/// charged the budget first; the answer is the same).
fn precheck(domain: &str) -> ApiResult<&str> {
	let raw = js::trim(domain);
	if raw.is_empty() {
		return Err(domain_required());
	}
	spoof_domain(raw).map_err(invalid)?;
	Ok(raw)
}

/// The TS controller without the route cache.
pub(crate) async fn controller<D: AuthDns>(dns: &D, domain: &str) -> ApiResult<SpoofCheckResult> {
	let raw = precheck(domain)?;
	check_domain_spoofability(dns, raw).await.map_err(invalid)
}

async fn run(state: &AppState, domain: Option<String>) -> ApiResult<Json<SpoofCheckResult>> {
	let domain = domain.unwrap_or_default();
	precheck(&domain)?;
	let result = state
		.fanout
		.run(SPEC, &domain, || controller(&state.dns, &domain))
		.await?;
	tracing::info!(domain = %result.domain, verdict = ?result.verdict, "spoof-checker");
	Ok(Json(result))
}

/// Spoof check
///
/// Answers whether attackers can forge email from your domain without permission. Analyzes DMARC enforcement policies, SPF '+all' loopholes, and subdomain vulnerabilities.
#[utoipa::path(post, path = "/v1/spoof-checker", tag = "Tools",
	request_body = SpoofCheckerBody,
	responses(
		(status = 200, description = "Spoofability verdict", body = SpoofCheckResult),
		(status = 400, description = "Missing or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Body does not match the schema", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "Global DNS budget spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<SpoofCheckResult>> {
	let domain = body_strings(body, &BODY_RULES)?
		.into_iter()
		.next()
		.flatten();
	run(&state, domain).await
}

/// `GET /v1/spoof-checker` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<SpoofCheckResult>> {
	let domain = query_strings(query, &QUERY_RULES)?
		.into_iter()
		.next()
		.flatten();
	run(&state, domain).await
}
