//! `POST /v1/smtp-providers/{provider_id}/test` (TS: `routes/smtp-provider/test-smtp-provider/*`).
//! Route limit `route_limit::SMTP_TEST`. Optional body (`extract::OptionalJsonBody`).

use axum::{
	Json,
	extract::{Path, State},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db::{self, SmtpProviderRow},
	models::{SmtpSecurity, TestBody, TestResponse, Validate},
	provider::{
		decrypt_smtp_password, find_org_smtp_provider, load_relay_domains, present_smtp_provider,
	},
	smtp::{SmtpConnectionConfig, send_smtp_test_email, test_smtp_connection},
};
use crate::{extract::OptionalJsonBody, route_limit, state::AppState};

/// `runSmtpProviderTest`: connect + auth against the relay (or, with
/// `email = (from, to)`, deliver a real test email) and persist the result
/// on the row. Returns the error (`None` on success) and the updated row.
pub async fn run_smtp_provider_test(
	state: &AppState,
	provider: &SmtpProviderRow,
	email: Option<(&str, &str)>,
) -> ApiResult<(Option<String>, SmtpProviderRow)> {
	let password = decrypt_smtp_password(&state.secrets, provider.password_enc.as_deref())?;

	let config = SmtpConnectionConfig {
		host: provider.host.clone(),
		port: provider.port,
		// The column is an enum of exactly these two.
		security: SmtpSecurity::parse(&provider.security).unwrap_or(SmtpSecurity::Starttls),
		username: provider.username.clone(),
		password,
	};
	let error = match email {
		Some((from, to)) => send_smtp_test_email(&state.config, &config, from, to).await?,
		None => test_smtp_connection(&state.config, &config).await?,
	};

	let row = db::record_test_result(&state.db, &provider.id, error.as_deref())
		.await
		.map_err(ApiError::internal)?;
	Ok((error, row.unwrap_or_else(|| provider.clone())))
}

/// `testSmtpProviderController`.
pub(super) async fn test_provider(
	state: &AppState,
	organization_id: &str,
	provider_id: &str,
	to: Option<&str>,
	from: Option<&str>,
) -> ApiResult<TestResponse> {
	let provider = find_org_smtp_provider(&state.db, organization_id, provider_id).await?;
	let domains = load_relay_domains(&state.db, std::slice::from_ref(&provider.id)).await?;
	let sender = match from {
		Some(from) => from.to_string(),
		None => format!(
			"hello@{}",
			domains
				.get(&provider.id)
				.and_then(|list| list.first())
				.map_or(provider.host.as_str(), |d| d.domain.as_str())
		),
	};
	let email = to
		.filter(|to| !to.is_empty())
		.map(|to| (sender.as_str(), to));
	let (error, row) = run_smtp_provider_test(state, &provider, email).await?;
	Ok(TestResponse {
		ok: error.is_none(),
		error,
		provider: present_smtp_provider(&row, domains.get(&row.id).map(Vec::as_slice)),
	})
}

/// Test SMTP provider
///
/// Connects to the relay, negotiates STARTTLS and authenticates. Pass `to` to also deliver a real test email (from `from`, default hello@ the first sending domain).
#[utoipa::path(
	post,
	path = "/v1/smtp-providers/{provider_id}/test",
	tag = "SMTP Providers",
	operation_id = "postApiDomainV1Smtp-providersByProvider_idTest",
	params(("provider_id" = String, Path)),
	request_body(content = Option<TestBody>, content_type = "application/json"),
	responses(
		(status = 200, body = TestResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn test_smtp_provider(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(provider_id): Path<String>,
	OptionalJsonBody(body): OptionalJsonBody<TestBody>,
) -> Response {
	if let Some(body) = &body
		&& let Err(error) = body.validate()
	{
		return error.into_response();
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	route_limit::limited(&state, &ctx, &route_limit::SMTP_TEST, async {
		let body = body.unwrap_or_default();
		test_provider(
			&state,
			&organization_id,
			&provider_id,
			body.to.as_deref(),
			body.from.as_deref(),
		)
		.await
		.map(Json)
		.into_response()
	})
	.await
}
