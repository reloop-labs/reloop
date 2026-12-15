//! `PATCH /v1/smtp-providers/{provider_id}` (TS: `routes/smtp-provider/update-smtp-provider/*`).
//! Route limit `route_limit::SMTP_UPDATE`.

use axum::{
	Json,
	extract::{Path, State},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db::{self, SmtpProviderUpdate},
	models::{SmtpProvider, UpdateBody, Validate, port},
	provider::{
		assert_security_allowed, encrypt_smtp_password, find_org_smtp_provider, load_relay_domains,
		present_smtp_provider, resolve_smtp_host,
	},
	relay_domain::{AttachRelayDomain, attach_relay_domain, publish_relay_domain_event},
};
use crate::{
	errors::{domain as domain_errors, smtp_provider as smtp_errors},
	extract::JsonBody,
	route_limit,
	state::AppState,
};

/// Security deviation from the TS: moving a relay to a different host
/// without sending `password` would let any org credential point the stored
/// password at its own server and read it out via `/test` (or a send).
/// The stored password is only ever sent to the host it was saved for.
pub(super) fn assert_password_for_new_host(stored_host: &str, body: &UpdateBody) -> ApiResult<()> {
	let host_changes = body
		.host
		.as_deref()
		.is_some_and(|host| host.trim().to_lowercase() != stored_host.to_lowercase());
	if host_changes && body.password.is_none() {
		return Err(smtp_errors::password_required_for_new_host());
	}
	Ok(())
}

/// Whether the update sets any column (drizzle refuses an empty `.set`).
fn has_values(update: &SmtpProviderUpdate) -> bool {
	update.name.is_some()
		|| update.host.is_some()
		|| update.port.is_some()
		|| update.security.is_some()
		|| update.username.is_some()
		|| update.password_enc.is_some()
}

/// `updateSmtpProviderController`.
pub(super) async fn update(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	provider_id: &str,
	body: UpdateBody,
) -> ApiResult<SmtpProvider> {
	let existing = find_org_smtp_provider(&state.db, organization_id, provider_id).await?;
	assert_password_for_new_host(&existing.host, &body)?;

	let mut update = SmtpProviderUpdate::default();
	if let Some(name) = &body.name {
		update.name = Some(name.trim().to_string());
	}
	if let Some(host) = &body.host {
		let host = host.trim().to_lowercase();
		resolve_smtp_host(&state.config, &host).await?;
		update.host = Some(host);
	}
	if let Some(value) = body.port {
		update.port = Some(port(value));
	}
	if let Some(security) = body.security {
		assert_security_allowed(security)?;
		update.security = Some(security.as_str());
	}
	if let Some(username) = &body.username {
		update.username = Some(username.trim().to_string());
	}
	if let Some(password) = &body.password {
		update.password_enc = Some(encrypt_smtp_password(&state.secrets, password)?);
	}

	// Any connection change invalidates the last test result.
	update.reset_status = update.host.is_some()
		|| update.port.is_some()
		|| update.security.is_some()
		|| update.username.is_some()
		|| update.password_enc.is_some();

	if !has_values(&update) {
		// drizzle's `.set({})` threw "No values to set" inside the
		// transaction (nothing written, the domain not attached) and the TS
		// answered a generic 500: a body with only `domain`, or none.
		return Err(ApiError::internal("No values to set"));
	}

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let row = db::update_in_org(&mut tx, organization_id, provider_id, &update)
		.await
		.map_err(ApiError::internal)?;
	// Optional: route one more sending domain through this relay.
	let mut attached = None;
	if row.is_some()
		&& let Some(domain) = body.domain.as_deref().filter(|d| !d.is_empty())
	{
		attached = Some(
			attach_relay_domain(
				&mut tx,
				&state.config,
				AttachRelayDomain {
					organization_id,
					user_id,
					domain_name: domain,
					smtp_provider_id: provider_id,
				},
			)
			.await?,
		);
	}
	tx.commit().await.map_err(ApiError::internal)?;

	let Some(row) = row else {
		return Err(domain_errors::database_error(
			"Failed to update SMTP provider",
		));
	};
	if let Some(attached) = &attached {
		publish_relay_domain_event(state, organization_id, attached).await?;
	}
	let domains = load_relay_domains(&state.db, std::slice::from_ref(&row.id)).await?;
	Ok(present_smtp_provider(
		&row,
		domains.get(&row.id).map(Vec::as_slice),
	))
}

/// Update SMTP provider
///
/// Updates a relay. Omit `password` to keep the stored one. Connection changes reset status to unverified.
#[utoipa::path(
	patch,
	path = "/v1/smtp-providers/{provider_id}",
	tag = "SMTP Providers",
	operation_id = "patchApiDomainV1Smtp-providersByProvider_id",
	params(("provider_id" = String, Path)),
	request_body = UpdateBody,
	responses(
		(status = 200, body = SmtpProvider),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn update_smtp_provider(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(provider_id): Path<String>,
	JsonBody(body): JsonBody<UpdateBody>,
) -> Response {
	if let Err(error) = body.validate() {
		return error.into_response();
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	route_limit::limited(&state, &ctx, &route_limit::SMTP_UPDATE, async {
		update(&state, &organization_id, &ctx.user_id, &provider_id, body)
			.await
			.map(Json)
			.into_response()
	})
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn an_update_without_columns_is_drizzles_500() {
		assert!(!has_values(&SmtpProviderUpdate::default()));
		assert!(has_values(&SmtpProviderUpdate {
			name: Some("Relay".into()),
			..SmtpProviderUpdate::default()
		}));
		let error = ApiError::internal("No values to set");
		assert_eq!(error.status, 500);
		assert_eq!(error.body.message, "Internal server error");
	}

	#[test]
	fn a_new_host_needs_the_password_in_the_same_request() {
		let body = UpdateBody {
			host: Some("mx.attacker.tld".into()),
			..UpdateBody::default()
		};
		let error = assert_password_for_new_host("smtp.sendgrid.net", &body).unwrap_err();
		assert_eq!(error.status, 422);

		let with_password = UpdateBody {
			host: Some("mx.attacker.tld".into()),
			password: Some("new-secret".into()),
			..UpdateBody::default()
		};
		assert!(assert_password_for_new_host("smtp.sendgrid.net", &with_password).is_ok());

		// The dashboard resends the unchanged host on every save.
		let same_host = UpdateBody {
			host: Some("  SMTP.sendgrid.net ".into()),
			port: Some(super::super::models::JsNumber(2525.0)),
			..UpdateBody::default()
		};
		assert!(assert_password_for_new_host("smtp.sendgrid.net", &same_host).is_ok());
		assert!(assert_password_for_new_host("smtp.sendgrid.net", &UpdateBody::default()).is_ok());
	}
}
