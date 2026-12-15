//! `PATCH /v1/{domain_id}` (TS: `routes/domain/update-domain/*`).
//! Route limit `route_limit::UPDATE`; audit `audit::UPDATED`.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events};
use serde_json::json;

use super::{
	create::{create_dns_records, generate_dns_records},
	db::{self, DomainUpdate},
	feature_update::{
		DomainFeatureFlags, DomainFeatureUpdate, receiving_turned_off,
		resolve_domain_feature_flags, sending_turned_off,
		should_reverify_domain_after_feature_update, tracking_turned_off,
	},
	models::{DomainResponse, UpdateDomainBody},
	quota::assert_custom_domain_quota,
	respond::{self, Audited},
};
use crate::{
	audit::{self, RequestInfo},
	errors,
	extract::{ElysiaBody, body_as},
	route_limit,
	routes::{
		smtp_providers::{
			provider::find_org_smtp_provider,
			relay_domain::{RelaySettings, relay_activation},
		},
		verify::service::verify_dns_record,
	},
	shared::{
		ensure_records::{RecordOwner, ensure_tracking_cname_record},
		rows::{DomainRow, find_domain, find_domain_with_records, now},
	},
	state::AppState,
};

/// `DOMAIN_UPDATE_WEBHOOK_EVENT.id`.
pub const DOMAIN_UPDATE_EVENT: &str = "domain.update";

/// Update domain
///
/// Updates a domain
#[utoipa::path(
	patch,
	path = "/v1/{domain_id}",
	tag = "Domains",
	operation_id = "patchApiDomainV1ByDomain_id",
	params(("domain_id" = String, Path)),
	request_body = UpdateDomainBody,
	responses(
		(status = 200, body = DomainResponse),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn update_domain(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(domain_id): Path<String>,
	ElysiaBody(body): ElysiaBody,
) -> Response {
	// A refused body never reached the hook or the rate limit (Elysia
	// validated first).
	let body = match body_as::<UpdateDomainBody>(&body, false) {
		Ok(body) => body,
		Err(error) => return error.into_response(),
	};
	let audit_body = body.audit_body();
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	respond::limited(
		&state,
		&ctx,
		&request,
		Some(&audit_body),
		&audit::UPDATED,
		StatusCode::OK,
		&route_limit::UPDATE,
		async {
			let result =
				update_domain_controller(&state, &domain_id, &organization_id, &body).await;
			if result.is_err() {
				tracing::error!("Error updating domain settings");
			}
			result
		},
	)
	.await
}

/// `ensureReloopDnsRecords`: domains auto-created for a relay have no
/// DKIM/SPF/DMARC yet; add them.
async fn ensure_reloop_dns_records(state: &AppState, existing: &DomainRow) -> ApiResult<()> {
	if db::has_live_dkim(&state.db, &existing.id)
		.await
		.map_err(ApiError::internal)?
	{
		return Ok(());
	}
	let generated =
		generate_dns_records(state, &existing.domain, &existing.tracking_subdomain).await?;
	create_dns_records(
		state,
		&existing.id,
		&existing.organization_id,
		&existing.user_id,
		&existing.domain,
		&generated,
	)
	.await
}

/// `Object.assign(updateData, await relayActivation(db, domainId))`: the
/// activation's fields win.
fn apply_relay_activation(update: &mut DomainUpdate, relay: RelaySettings) {
	update.status = Some(relay.status);
	update.system_verified = Some(relay.system_verified);
	update.user_verified_domain = Some(relay.user_verified_domain);
	update.verification_failed_reason = Some(None);
	update.is_sending_email_enabled = Some(true);
	update.is_receiving_email_enabled = relay
		.is_receiving_email_enabled
		.or(update.is_receiving_email_enabled);
	update.is_click_tracking_enabled = relay
		.is_click_tracking_enabled
		.or(update.is_click_tracking_enabled);
	update.is_open_tracking_enabled = relay
		.is_open_tracking_enabled
		.or(update.is_open_tracking_enabled);
	update.is_tracking_domain = relay.is_tracking_domain.or(update.is_tracking_domain);
}

/// `updateDomainController`.
pub async fn update_domain_controller(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	body: &UpdateDomainBody,
) -> ApiResult<Audited<DomainResponse>> {
	tracing::info!("Updating domain");
	let Some(existing) = find_domain(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		tracing::warn!("Domain not found");
		return Err(errors::domain::domain_not_found(domain_id));
	};

	let mut update = DomainUpdate {
		is_sending_email_enabled: body.sending_email,
		is_receiving_email_enabled: body.receiving_email,
		is_click_tracking_enabled: body.click_tracking,
		is_open_tracking_enabled: body.open_tracking,
		tls: body.tls.map(|tls| tls.as_str().to_string()),
		..DomainUpdate::default()
	};

	let mut leaving_relay = false;
	if let Some(provider_id) = &body.smtp_provider_id {
		match provider_id {
			Some(provider_id) => {
				find_org_smtp_provider(&state.db, organization_id, provider_id).await?;
				// Relay domains need no Reloop sending DNS, only proof of DNS
				// control (the ownership TXT) unless the domain already verified.
				let mut conn = state.db.acquire().await.map_err(ApiError::internal)?;
				apply_relay_activation(&mut update, relay_activation(&mut conn, domain_id).await?);
			}
			None if existing.smtp_provider_id.is_some() => {
				leaving_relay = true;
				// Direct delivery needs our DNS; re-verify below.
				update.status = Some("pending");
				update.system_verified = Some(false);
			}
			None => {}
		}
		update.smtp_provider_id = Some(provider_id.clone());
	}

	if leaving_relay {
		// Relay domains don't count toward the custom-domain cap; this one is
		// about to, so check the slot under the same lock.
		let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
		assert_custom_domain_quota(&mut tx, organization_id).await?;
		tx.commit().await.map_err(ApiError::internal)?;
		ensure_reloop_dns_records(state, &existing).await?;
	}

	db::update_domain(&state.db, domain_id, organization_id, &update, now())
		.await
		.map_err(ApiError::internal)?;

	let previous = DomainFeatureFlags {
		sending: existing.is_sending_email_enabled,
		receiving: existing.is_receiving_email_enabled,
		click_tracking: existing.is_click_tracking_enabled,
		open_tracking: existing.is_open_tracking_enabled,
	};
	let next = resolve_domain_feature_flags(
		previous,
		DomainFeatureUpdate {
			sending: body.sending_email,
			receiving: body.receiving_email,
			click_tracking: body.click_tracking,
			open_tracking: body.open_tracking,
		},
	);
	let tracking_enabled = next.click_tracking || next.open_tracking;
	let should_reverify = leaving_relay
		|| should_reverify_domain_after_feature_update(&existing.status, previous, next);

	if sending_turned_off(previous, next) {
		db::reset_sending_records(&state.db, domain_id, now())
			.await
			.map_err(ApiError::internal)?;
	}
	if receiving_turned_off(previous, next) {
		db::reset_records(&state.db, domain_id, "MX", "receiving", now())
			.await
			.map_err(ApiError::internal)?;
	}
	if tracking_turned_off(previous, next) {
		db::reset_records(&state.db, domain_id, "CNAME", "tracking", now())
			.await
			.map_err(ApiError::internal)?;
	} else if tracking_enabled {
		ensure_tracking_cname_record(
			&state.db,
			&state.config,
			RecordOwner {
				domain_id,
				organization_id,
				user_id: &existing.user_id,
				domain: &existing.domain,
			},
			Some(&existing.tracking_subdomain),
		)
		.await
		.map_err(ApiError::internal)?;
	}

	if should_reverify
		&& let Err(error) = verify_dns_record(state, domain_id, organization_id).await
	{
		tracing::error!(
			"Failed to trigger DNS verification after domain settings update: {}",
			error.body.message
		);
	}

	let Some(updated) = find_domain_with_records(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain::database_error("Failed to update domain"));
	};
	let row = &updated.domain;
	let records = &updated.dns_records;
	let mut response = DomainResponse::base(row, records);
	response.smtp_provider_id = Some(row.smtp_provider_id.clone());
	response.event = Some(DOMAIN_UPDATE_EVENT.into());
	// Elysia normalized the response to the schema in place before the
	// audit hook read it: the hook recorded the response body.
	let raw = serde_json::to_value(&response).map_err(ApiError::internal)?;

	state
		.bus
		.publish(
			events::DOMAIN_UPDATED,
			&json!({ "domainId": domain_id, "domain": row.domain, "organizationId": organization_id }),
		)
		.await
		.map_err(ApiError::internal)?;

	Ok(Audited {
		body: response,
		raw,
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::routes::smtp_providers::relay_domain::UNVERIFIED_RELAY;

	#[test]
	fn relay_activation_overrides_the_requested_flags() {
		let mut update = DomainUpdate {
			is_receiving_email_enabled: Some(true),
			is_click_tracking_enabled: Some(true),
			tls: Some("enforced".into()),
			..DomainUpdate::default()
		};
		apply_relay_activation(&mut update, UNVERIFIED_RELAY);
		assert_eq!(update.status, Some("pending"));
		assert_eq!(update.is_receiving_email_enabled, Some(false));
		assert_eq!(update.is_click_tracking_enabled, Some(false));
		assert_eq!(update.is_sending_email_enabled, Some(true));
		assert_eq!(update.tls.as_deref(), Some("enforced"));
		assert_eq!(update.verification_failed_reason, Some(None));

		// A verified relay keeps what the record status allows (None leaves
		// the requested value alone).
		let mut update = DomainUpdate {
			is_receiving_email_enabled: Some(true),
			..DomainUpdate::default()
		};
		apply_relay_activation(
			&mut update,
			RelaySettings {
				status: "active",
				system_verified: true,
				user_verified_domain: true,
				is_receiving_email_enabled: None,
				is_click_tracking_enabled: Some(false),
				is_open_tracking_enabled: Some(false),
				is_tracking_domain: Some(false),
			},
		);
		assert_eq!(update.status, Some("active"));
		assert_eq!(update.is_receiving_email_enabled, Some(true));
		assert_eq!(update.is_tracking_domain, Some(false));
	}
}
