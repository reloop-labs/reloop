//! `temp-email-checker` (alias `check`): is an address or bare domain
//! disposable, a role mailbox or a free provider, and does it have MX.
//! Port of `routes/tools/temp-email-checker`.
//!
//! The controller ([`check_address`]) is shared with `email_health_check`.
//! Logs carry the domain and verdict only, never the local part.

pub mod dns;
pub mod js;
pub mod models;
pub mod score;

use axum::{
	Json,
	body::Bytes,
	extract::{State, rejection::BytesRejection},
	http::Uri,
};
use reloop_service::{ApiResult, error::ApiErrorBody};

use self::{
	dns::{CheckDns, LiveDns, MxLookup},
	js::{js_len, js_trim, query_map, required_string},
	models::{CheckBody, CheckDisposableMatch, CheckResponse, CheckSignals, MatchKind, kind_of},
	score::{MxStatus, ScoringInput, score_check},
};
use crate::{config::limits::MAX_INPUT_LENGTH, errors, state::AppState};

/// [`CheckDns`] over the service's resolvers.
pub fn live_dns(state: &AppState) -> LiveDns {
	LiveDns {
		dns: state.dns.clone(),
		dnsbl: state.dnsbl.0.clone(),
	}
}

/// `email` from a JSON body (`checkBody`: string, 1-400 UTF-16 units).
pub fn email_from_body(body: Result<Bytes, BytesRejection>) -> ApiResult<String> {
	let body = js::json_object(body)?;
	required_string(body.get("email"), "body", "email", 1, MAX_INPUT_LENGTH)
}

/// `email` from the query string (`checkQuery`).
pub fn email_from_query(uri: &Uri) -> ApiResult<String> {
	let query = query_map(uri)?;
	let value = query
		.get("email")
		.map(|v| serde_json::Value::String(v.clone()));
	required_string(value.as_ref(), "query", "email", 1, MAX_INPUT_LENGTH)
}

/// `tempEmailCheckerController`.
pub async fn check_address<D: CheckDns>(dns: &D, input: &str) -> ApiResult<CheckResponse> {
	let trimmed = js_trim(input);
	if trimmed.is_empty() {
		return Err(errors::empty_input());
	}
	if js_len(trimmed) > MAX_INPUT_LENGTH {
		return Err(errors::input_too_long());
	}

	let result = email_validation::evaluate(trimmed);
	let domain = result.domain.as_deref();
	let needs_dnsbl = domain.is_some() && !result.is_disposable && !result.is_allowlisted;

	let mx_future = async {
		match domain {
			Some(domain) => Some(dns.mx(domain).await),
			None => None,
		}
	};
	let dnsbl_future = async {
		match domain {
			Some(domain) if needs_dnsbl => dns.dnsbl(domain).await.listed,
			_ => false,
		}
	};
	let (mx, dnsbl_listed) = tokio::join!(mx_future, dnsbl_future);

	let (mx_status, mx_records) = match mx {
		None => (MxStatus::Skipped, Vec::new()),
		Some(MxLookup::Ok(records)) => (MxStatus::Ok, records),
		Some(MxLookup::Empty) => (MxStatus::Empty, Vec::new()),
		Some(MxLookup::Error) => (MxStatus::Error, Vec::new()),
	};

	let mut is_disposable = result.is_disposable || dnsbl_listed;
	let exact = |domain: &str| CheckDisposableMatch {
		kind: MatchKind::Exact,
		domain: domain.to_string(),
		pattern: None,
	};
	let mut disposable_match = match (&result.disposable_match, domain) {
		(Some(matched), _) => Some(CheckDisposableMatch::from(matched)),
		(None, Some(domain)) if dnsbl_listed => Some(exact(domain)),
		_ => None,
	};

	if !is_disposable
		&& !result.is_allowlisted
		&& mx_status == MxStatus::Ok
		&& !mx_records.is_empty()
		&& dns.disposable_mx(&mx_records).await
		&& let Some(domain) = domain
	{
		is_disposable = true;
		disposable_match = Some(exact(domain));
	}

	let score = score_check(&ScoringInput {
		is_valid_syntax: result.is_valid_syntax,
		is_disposable,
		wildcard: disposable_match
			.as_ref()
			.is_some_and(|m| m.kind == MatchKind::Wildcard),
		is_allowlisted: result.is_allowlisted,
		is_role_address: result.is_role_address,
		is_free_provider: result.is_free_provider,
		mx_status,
	});

	let base_verdict = if is_disposable {
		models::CheckVerdict::Disposable
	} else {
		result.verdict.into()
	};
	let verdict = if mx_status == MxStatus::Empty && !is_disposable {
		models::CheckVerdict::Invalid
	} else {
		base_verdict
	};

	Ok(CheckResponse {
		kind: kind_of(&result),
		domain: result.domain.clone(),
		unicode_domain: result.unicode_domain.clone(),
		verdict,
		is_valid_syntax: result.is_valid_syntax,
		syntax_failure: result.syntax_failure.map(|f| f.as_str().to_string()),
		is_disposable,
		disposable_match,
		is_allowlisted: result.is_allowlisted,
		is_role_address: result.is_role_address,
		is_free_provider: result.is_free_provider,
		signals: CheckSignals {
			syntax: result.signals.syntax.into(),
			disposable: if is_disposable {
				models::Signal::Fail
			} else {
				result.signals.disposable.into()
			},
			role: result.signals.role.into(),
			free_provider: result.signals.free_provider.into(),
		},
		mx_records,
		confidence: score.confidence,
		risk_score: score.risk_score,
		flags: score.flags,
		input: result.input,
	})
}

async fn check(state: &AppState, input: &str) -> ApiResult<Json<CheckResponse>> {
	let result = check_address(&live_dns(state), input).await?;
	tracing::info!(
		domain = result.domain.as_deref().unwrap_or_default(),
		verdict = ?result.verdict,
		mx_count = result.mx_records.len(),
		"Evaluated address"
	);
	Ok(Json(result))
}

/// Temp email check
///
/// Reports whether an email address or bare domain is disposable, a role address, or from a free consumer provider. Public and unauthenticated; rate limited per IP. Nothing is stored.
#[utoipa::path(post, path = "/v1/temp-email-checker", tag = "Tools",
	request_body = CheckBody,
	responses(
		(status = 200, description = "Evaluation result", body = CheckResponse),
		(status = 400, description = "Empty or too long input", body = ApiErrorBody),
		(status = 422, description = "Invalid request", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<CheckResponse>> {
	check(&state, &email_from_body(body)?).await
}

/// `GET /v1/temp-email-checker` (hidden from the OpenAPI document, as in TS).
pub async fn get(State(state): State<AppState>, uri: Uri) -> ApiResult<Json<CheckResponse>> {
	check(&state, &email_from_query(&uri)?).await
}

/// `POST /v1/check` (hidden from the OpenAPI document, as in TS).
pub async fn check_post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<CheckResponse>> {
	check(&state, &email_from_body(body)?).await
}

/// `GET /v1/check` (hidden from the OpenAPI document, as in TS).
pub async fn check_get(State(state): State<AppState>, uri: Uri) -> ApiResult<Json<CheckResponse>> {
	check(&state, &email_from_query(&uri)?).await
}

#[cfg(test)]
pub mod fixture;

#[cfg(test)]
mod tests;
