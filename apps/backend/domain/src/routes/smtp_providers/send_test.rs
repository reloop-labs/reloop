//! `POST /v1/smtp-providers/test-send` (TS: `routes/smtp-provider/send-test-email/*`).
//! Route limit `route_limit::SMTP_TEST_SEND`.

use axum::{
	Json,
	extract::State,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	models::{SendTestBody, SendTestResponse, SmtpSecurity, Validate, port},
	provider::assert_security_allowed,
	smtp::{SmtpConnectionConfig, send_smtp_test_email},
};
use crate::{extract::JsonBody, route_limit, state::AppState};

/// `sendTestEmailController`: try credentials end to end before saving:
/// connect, log in, deliver.
async fn send_test(state: &AppState, body: SendTestBody) -> ApiResult<SendTestResponse> {
	let security = body.security.unwrap_or(SmtpSecurity::Starttls);
	assert_security_allowed(security)?;
	let error = send_smtp_test_email(
		&state.config,
		&SmtpConnectionConfig {
			host: body.host.trim().to_lowercase(),
			port: port(body.port),
			security,
			username: Some(body.username.trim().to_string()),
			password: Some(body.password),
		},
		body.from.trim(),
		body.to.trim(),
	)
	.await?;
	Ok(SendTestResponse {
		ok: error.is_none(),
		error,
	})
}

/// Send a test email
///
/// Sends a real test email through SMTP credentials without saving them, so you can confirm the server accepts your login and From address. `ok: false` carries the server's error.
#[utoipa::path(
	post,
	path = "/v1/smtp-providers/test-send",
	tag = "SMTP Providers",
	operation_id = "postApiDomainV1Smtp-providersTest-send",
	request_body = SendTestBody,
	responses(
		(status = 200, body = SendTestResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn send_test_email(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<SendTestBody>,
) -> Response {
	if let Err(error) = body.validate() {
		return error.into_response();
	}
	route_limit::limited(&state, &ctx, &route_limit::SMTP_TEST_SEND, async {
		send_test(&state, body).await.map(Json).into_response()
	})
	.await
}
