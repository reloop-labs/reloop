//! `spam-check`: deterministic spam rules over a subject and body, plus the
//! Gemini rewrite. Port of `routes/tools/spam-check`.
//!
//! `js` (JS-compatible string and number helpers) and `request` (TypeBox-like
//! input checks) are shared with the blocklist, BIMI, domain-age and
//! domain-reputation modules.

pub mod js;
pub mod request;
pub mod rewrite;
pub mod rules;

#[cfg(test)]
mod http_tests;

use std::collections::HashMap;

use axum::{
	Json,
	body::Bytes,
	extract::{Query, State, rejection::QueryRejection},
};
use reloop_service::{ApiResult, error::ApiErrorBody};
use serde::Deserialize;
use utoipa::ToSchema;

use self::{
	request::Input,
	rewrite::RewriteResult,
	rules::{SpamCheckResult, check_spam},
};
use crate::state::AppState;

const MAX_SUBJECT: usize = 1000;
const MAX_BODY: usize = 50_000;

/// `spamCheckBody` / `spamRewriteBody`.
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct SpamCheckBody {
	/// Email subject line to evaluate (at most 1,000 characters).
	#[schema(max_length = 1000, example = "Your monthly analytics report is ready")]
	subject: Option<String>,
	/// Email body text or copy to evaluate (at most 50,000 characters).
	#[schema(
		max_length = 50000,
		example = "Hi Alex, your weekly report has been generated..."
	)]
	body: Option<String>,
}

fn fields(input: &Input) -> ApiResult<(String, String)> {
	Ok((
		input
			.optional("subject", 0, MAX_SUBJECT)?
			.unwrap_or_default(),
		input.optional("body", 0, MAX_BODY)?.unwrap_or_default(),
	))
}

fn check(input: &Input) -> ApiResult<Json<SpamCheckResult>> {
	let (subject, body) = fields(input)?;
	let result = check_spam(&subject, &body);
	tracing::info!(
		score = result.score,
		verdict = ?result.verdict,
		"Evaluated email content spam score"
	);
	Ok(Json(result))
}

/// Spam check
///
/// Evaluates an email subject line and body copy against deterministic spam rules, trigger words, URL shorteners, and caps ratios. Public and unauthenticated; rate limited per IP. Nothing is stored.
#[utoipa::path(post, path = "/v1/spam-check", tag = "Tools",
	request_body = SpamCheckBody,
	responses(
		(status = 200, description = "Spam score, triggers and issues", body = SpamCheckResult),
		(status = 400, description = "Malformed JSON", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn post(body: Bytes) -> ApiResult<Json<SpamCheckResult>> {
	check(&request::body(&body)?)
}

/// `GET /v1/spam-check` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<SpamCheckResult>> {
	check(&request::query(query)?)
}

/// AI spam rewrite
///
/// Rewrites email subject and body copy to eliminate spam triggers and maximize inbox placement. Uses Gemini with a global daily budget.
#[utoipa::path(post, path = "/v1/spam-check/rewrite", tag = "Tools",
	request_body = SpamCheckBody,
	responses(
		(status = 200, description = "Rewritten subject and body", body = RewriteResult),
		(status = 400, description = "Malformed JSON", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 502, description = "The AI service failed", body = ApiErrorBody),
		(status = 503, description = "Not configured, or the daily budget is spent", body = ApiErrorBody),
	))]
pub async fn rewrite(State(state): State<AppState>, body: Bytes) -> ApiResult<Json<RewriteResult>> {
	let (subject, body) = fields(&request::body(&body)?)?;
	rewrite::rewrite(
		state.config.gemini_api_key.as_deref(),
		&state.gemini_budget,
		rewrite::GEMINI_URL,
		&subject,
		&body,
	)
	.await
	.map(Json)
}
