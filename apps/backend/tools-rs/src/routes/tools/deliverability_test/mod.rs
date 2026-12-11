//! `deliverability-test`: the inbox tester. Create a session (a one-off
//! tester address), send mail to it (KumoMTA → NATS → [`subscriber`]) or
//! inject the raw MIME, then poll for the 0–10 report.
//!
//! Port of `routes/tools/deliverability-test` and the inbound subscriber.
//! mailparser is replaced by [`mime`] (mailsplit + mailparser semantics) and
//! [`html`] (html-to-text over htmlparser2); golden tests in `tests.rs`
//! compare both against outputs captured from the TS (`testdata/`).
//! Keep the handler names: `app.rs` routes to them.

pub mod analyzer;
pub mod html;
pub mod js;
pub mod mime;
pub mod report;
pub mod session;
pub mod subscriber;

use axum::{
	Extension, Json,
	body::Bytes,
	extract::{Path, State},
	http::request::Parts,
};
use reloop_service::{
	ApiError, ApiResult, error::ApiErrorBody, middleware::client_ip::client_ip_from_parts,
	middleware::route_limit::check_route_limit,
};

use self::{
	analyzer::{Network, dns::PublicDns},
	report::{CreateSessionResponse, GetSessionResponse, IngestResult, Session, SessionStatus},
	session::{generate_token, poll_session, process_inbound, store_session, tester_address},
};
use super::{
	blocklist_check::query::DnsblLookups,
	spam_check::request,
	temp_email_checker::js::{invalid, js_len},
};
use crate::{
	config::limits::{MAX_INJECT_BYTES, MAX_INTERNAL_INJECT_BYTES, TEST_SESSION_TTL_SECONDS},
	limits::DELIVERABILITY_SESSION,
	middleware::InternalCaller,
	state::AppState,
};

/// `params.token` `maxLength`.
const MAX_TOKEN_LENGTH: usize = 320;

fn session_limited() -> ApiError {
	ApiError::new(429, "Rate limit exceeded")
		.why(format!(
			"Too many test sessions created from this IP (limit: {} per hour).",
			DELIVERABILITY_SESSION.max
		))
		.fix("Wait a few minutes or reuse your active test address.")
}

fn anonymous_too_large() -> ApiError {
	ApiError::new(413, "Message too large")
		.why(format!(
			"Anonymous injection accepts up to {} MB of MIME.",
			MAX_INJECT_BYTES / 1024 / 1024
		))
		.fix("Send the test email to the tester address instead.")
}

/// Create inbox test
///
/// Generates a unique ephemeral email address (e.g. test-a1b2c3@mailtest.reloop.sh) to send a test email from your mail server or ESP.
#[utoipa::path(post, path = "/v1/deliverability-test", tag = "Tools",
	responses(
		(status = 200, description = "The tester address and how to poll for its report", body = CreateSessionResponse),
		(status = 429, description = "Too many test sessions from this IP", body = ApiErrorBody),
	))]
pub async fn create(
	State(state): State<AppState>,
	parts: Parts,
) -> ApiResult<Json<CreateSessionResponse>> {
	// The TS keyed unknown clients as 127.0.0.1 here.
	let ip =
		client_ip_from_parts(&parts).map_or_else(|| "127.0.0.1".to_string(), |ip| ip.to_string());
	let key = format!("rate-limit:{}:{ip}", DELIVERABILITY_SESSION.namespace);
	// Re-arms a counter that lost its TTL; fails open when Redis is down.
	if check_route_limit(&state.redis, &key, &DELIVERABILITY_SESSION)
		.await
		.limited
	{
		return Err(session_limited());
	}

	let raw = generate_token();
	let token = format!("test-{raw}");
	let address = tester_address(
		&token,
		&state.config.tester_email,
		&state.config.tester_domain,
	);
	let now = chrono::Utc::now();
	let expires_at = (now + chrono::Duration::seconds(TEST_SESSION_TTL_SECONDS as i64))
		.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
	let session = Session {
		token: token.clone(),
		address: address.clone(),
		status: SessionStatus::Pending,
		created_at: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
		expires_at: expires_at.clone(),
		report: None,
		error: None,
	};
	store_session(&state.cache, &raw, &session).await;
	tracing::info!("Created deliverability test session");

	Ok(Json(CreateSessionResponse {
		poll_url: format!(
			"{}/api/tools/v1/deliverability-test/{token}",
			state.config.base_url
		),
		token,
		address,
		expires_at,
	}))
}

/// Inbox test report
///
/// Poll for test results. Returns 'pending' while waiting for the email to arrive, or 'received' with the complete 0–10 score and diagnostic breakdown once ingested.
#[utoipa::path(get, path = "/v1/deliverability-test/{token}", tag = "Tools",
	params(("token" = String, Path, description = "The unique session token returned when the test address was created.", max_length = 320)),
	responses(
		(status = 200, description = "The session: pending, received (with the report), error, or expired", body = GetSessionResponse),
		(status = 422, description = "Token too long", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn poll(
	State(state): State<AppState>,
	Path(token): Path<String>,
) -> ApiResult<Json<GetSessionResponse>> {
	if js_len(&token) > MAX_TOKEN_LENGTH {
		return Err(invalid(
			"params",
			"/token",
			&format!("Expected string length less or equal to {MAX_TOKEN_LENGTH}"),
		));
	}
	Ok(Json(poll_session(&state.cache, &token).await))
}

/// Ingest test email
///
/// Analyze raw MIME addressed to an active deliverability test address and complete that session's report. Anonymous callers are limited per IP and to 1 MB.
#[utoipa::path(post, path = "/v1/deliverability-test/inject", tag = "Tools",
	request_body(content = Object, description = "`{ \"rawMime\": \"<RFC 822 message>\" }`: raw MIME addressed to an active tester address."),
	responses(
		(status = 200, description = "Whether a session was found and analyzed", body = IngestResult),
		(status = 400, description = "Malformed JSON", body = ApiErrorBody),
		(status = 413, description = "Message too large", body = ApiErrorBody),
		(status = 422, description = "Invalid body", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn inject(
	State(state): State<AppState>,
	Extension(InternalCaller(internal)): Extension<InternalCaller>,
	body: Bytes,
) -> ApiResult<Json<IngestResult>> {
	let raw = request::body(&body)?.required("rawMime", 0, MAX_INTERNAL_INJECT_BYTES)?;
	drop(body);
	// Anonymous callers are allowed (a message only completes the session
	// whose 128-bit token it names) but limited to 1 MB; the per-IP limit
	// and the body cap ran in `inject_guard`.
	if !internal && js_len(&raw) > MAX_INJECT_BYTES {
		return Err(anonymous_too_large());
	}
	let dns = PublicDns::new(&state.dns);
	let dnsbl = DnsblLookups::new(&state.dnsbl.0);
	let result = process_inbound(
		&state.cache,
		Network {
			dns: &dns,
			dnsbl: &dnsbl,
			dqs_key: state.config.spamhaus_dqs_key.as_deref(),
			prober: state.http,
		},
		raw,
	)
	.await;
	Ok(Json(result))
}

#[cfg(test)]
mod tests;
