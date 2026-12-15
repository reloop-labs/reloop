//! `POST /v1/smtp-providers` (TS: `routes/smtp-provider/create-smtp-provider/*`).
//! Route limit `route_limit::SMTP_CREATE`; 201. Not audited in the TS.

use axum::{
	Json,
	extract::State,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db::{self, NewSmtpProvider},
	models::{CreateBody, SmtpProvider, SmtpProviderDomain, SmtpSecurity, Validate, port},
	provider::{
		assert_security_allowed, assert_smtp_provider_quota, encrypt_smtp_password,
		present_smtp_provider, resolve_smtp_host,
	},
	relay_domain::{
		AttachRelayDomain, attach_relay_domain, normalize_relay_domain, publish_relay_domain_event,
	},
	test::run_smtp_provider_test,
};
use crate::{extract::JsonBody, route_limit, state::AppState};

/// `createSmtpProviderController`: one-step setup. Store the relay, create
/// (or reuse) the sending domain and point it at the relay, then test the
/// connection. The user never has to add or verify the domain separately.
async fn create(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	body: CreateBody,
) -> ApiResult<SmtpProvider> {
	let security = body.security.unwrap_or(SmtpSecurity::Starttls);
	let host = body.host.trim().to_lowercase();
	let domain_name = normalize_relay_domain(&state.config, &body.domain)?;
	assert_security_allowed(security)?;
	resolve_smtp_host(&state.config, &host).await?;
	let password_enc = encrypt_smtp_password(&state.secrets, &body.password)?;

	let name = body
		.name
		.as_deref()
		.map(str::trim)
		.filter(|n| !n.is_empty())
		.unwrap_or(&domain_name)
		.to_string();
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	assert_smtp_provider_quota(&mut tx, organization_id).await?;
	let row = db::insert(
		&mut tx,
		NewSmtpProvider {
			organization_id,
			name: &name,
			host: &host,
			port: port(body.port),
			security: security.as_str(),
			username: body.username.trim(),
			password_enc: &password_enc,
		},
	)
	.await
	.map_err(ApiError::internal)?;
	let attached = attach_relay_domain(
		&mut tx,
		&state.config,
		AttachRelayDomain {
			organization_id,
			user_id,
			domain_name: &domain_name,
			smtp_provider_id: &row.id,
		},
	)
	.await?;
	tx.commit().await.map_err(ApiError::internal)?;

	if let Err(error) = publish_relay_domain_event(state, organization_id, &attached).await {
		tracing::warn!("Failed to publish relay domain event: {error:#}");
	}

	// Test right away so the user sees "Connected" or the exact error.
	let tested = match run_smtp_provider_test(state, &row, None).await {
		Ok((_, tested)) => tested,
		Err(_) => row,
	};

	Ok(present_smtp_provider(
		&tested,
		Some(&[SmtpProviderDomain {
			id: attached.domain_id,
			domain: attached.domain,
		}]),
	))
}

/// Create SMTP provider
///
/// Stores a bring-your-own SMTP relay and sets up `domain` to send through it in one step: the domain is created (or reused) automatically and the connection is tested immediately. The domain needs no Reloop sending DNS records, only the ownership TXT record (returned in its DNS records) to prove you control it; it stays `pending` until that record verifies.
#[utoipa::path(
	post,
	path = "/v1/smtp-providers",
	tag = "SMTP Providers",
	operation_id = "postApiDomainV1Smtp-providers",
	request_body = CreateBody,
	responses(
		(status = 201, body = SmtpProvider),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 402, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn create_smtp_provider(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<CreateBody>,
) -> Response {
	if let Err(error) = body.validate() {
		return error.into_response();
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	route_limit::limited(&state, &ctx, &route_limit::SMTP_CREATE, async {
		match create(&state, &organization_id, &ctx.user_id, body).await {
			Ok(provider) => (StatusCode::CREATED, Json(provider)).into_response(),
			Err(error) => error.into_response(),
		}
	})
	.await
}
