//! `who-sends`: which providers a domain authorizes to send its mail
//! (`routes/tools/who-sends`). Reuses the auth-checker evaluation and adds
//! one level of nested SPF includes.
//!
//! Route contract: STANDARD tier, 16 KB body, `{domain ≤255}`, cached as
//! `who-sends` for 60 s (StatusEnvelope) under the raw domain, 35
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

use self::service::{WhoSendsInputError, WhoSendsReport, check_who_sends, who_sends_domain};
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

const LINK: &str = "https://reloop.sh/tools/who-sends";

const SPEC: FanoutSpec = FanoutSpec {
	tool: "who-sends",
	ttl_seconds: 60,
	dns_cost: dns_cost::WHO_SENDS,
	shape: CacheShape::StatusEnvelope,
};

const BODY_RULES: [StringRule; 1] = [StringRule::required("domain", 1, 255)];
const QUERY_RULES: [StringRule; 1] = [StringRule::optional("domain", 1, 255)];

/// `POST /v1/who-sends` body (`whoSendsBody`).
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct WhoSendsBody {
	/// The sending domain name or URL to analyze sender permissions for.
	#[schema(min_length = 1, max_length = 255, example = "stripe.com")]
	pub domain: String,
}

fn domain_required() -> ApiError {
	ApiError::new(400, "Domain parameter is required.")
		.why("Identifying authorized senders requires a sending domain name (e.g. stripe.com).")
		.fix("Provide a root domain or URL to inspect.")
		.link(LINK)
}

fn invalid(error: WhoSendsInputError) -> ApiError {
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
	who_sends_domain(raw).map_err(invalid)?;
	Ok(raw)
}

/// The TS controller without the route cache.
pub(crate) async fn controller<D: AuthDns>(dns: &D, domain: &str) -> ApiResult<WhoSendsReport> {
	let raw = precheck(domain)?;
	check_who_sends(dns, raw).await.map_err(invalid)
}

async fn run(state: &AppState, domain: Option<String>) -> ApiResult<Json<WhoSendsReport>> {
	let domain = domain.unwrap_or_default();
	precheck(&domain)?;
	let result = state
		.fanout
		.run(SPEC, &domain, || controller(&state.dns, &domain))
		.await?;
	tracing::info!(domain = %result.domain, verdict = ?result.verdict, senders = result.senders.len(), "who-sends");
	Ok(Json(result))
}

/// Who sends this email
///
/// Inspects which third-party email service providers (e.g. Google, Amazon SES, SendGrid, Mailchimp) are authorized to send email for a domain, and who owns the inbound mailbox.
#[utoipa::path(post, path = "/v1/who-sends", tag = "Tools",
	request_body = WhoSendsBody,
	responses(
		(status = 200, description = "Authorized senders", body = WhoSendsReport),
		(status = 400, description = "Missing or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Body does not match the schema", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "Global DNS budget spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<WhoSendsReport>> {
	let domain = body_strings(body, &BODY_RULES)?
		.into_iter()
		.next()
		.flatten();
	run(&state, domain).await
}

/// `GET /v1/who-sends` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<WhoSendsReport>> {
	let domain = query_strings(query, &QUERY_RULES)?
		.into_iter()
		.next()
		.flatten();
	run(&state, domain).await
}
