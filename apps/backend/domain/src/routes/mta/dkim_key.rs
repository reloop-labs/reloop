//! `POST /v1/dkim-key` (TS: `routes/kumomta/dkim-key/*`).
//! Hidden. `AuthKeyInternal`, then `internal_secret::assert_internal_secret`. Egress:
//! `crate::routes::sending_ips::egress::resolve_egress`.
//!
//! This returns the domain's DKIM *private* key. An org API key, OAuth token
//! or session alone must never get it: a leaked or domain-scoped key could
//! export every domain's signing key and keep spoofing after revocation
//! (keys don't rotate). Only KumoMTA holds the secret. `authKeyInternal`
//! still names the org: from the internal headers (mail-service injects) or
//! from the customer's API key that KumoMTA forwards next to the secret
//! (customer SMTP AUTH).

use std::sync::LazyLock;

use axum::{Json, extract::State, http::HeaderMap};
use regex::Regex;
use reloop_service::{ApiError, ApiResult, auth::AuthKeyInternal};

use super::{
	db,
	models::{DkimKeyBody, DkimKeyResponse},
};
use crate::{
	errors,
	extract::{JsonBody, field_error},
	internal_secret,
	routes::sending_ips::egress::{Egress, resolve_egress},
	state::AppState,
};

/// `recipients: t.Optional(t.Array(t.String(), { maxItems: 1000 }))`.
const MAX_RECIPIENTS: usize = 1000;

/// `/\._domainkey.*$/`.
static DOMAINKEY_SUFFIX: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"\._domainkey.*$").expect("valid regex"));

/// Get DKIM Key
///
/// Internal endpoint for KumoMTA to fetch the DKIM private key and selector for a given domain, used to sign outgoing emails. Also resolves the organization's sending IP (dedicated or shared). Requires the internal secret; an API key alone is refused.
pub async fn get_dkim_key(
	State(state): State<AppState>,
	AuthKeyInternal(ctx): AuthKeyInternal,
	headers: HeaderMap,
	JsonBody(body): JsonBody<DkimKeyBody>,
) -> ApiResult<Json<DkimKeyResponse>> {
	validate(&body)?;
	internal_secret::assert_internal_secret(
		internal_secret::header(&headers),
		state.config.configured_internal_secret.as_deref(),
	)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let recipients = body.recipients.unwrap_or_default();
	get_dkim_key_controller(&state, &body.domain_name, organization_id, &recipients)
		.await
		.map(Json)
}

/// The body schema's `maxItems`.
fn validate(body: &DkimKeyBody) -> ApiResult<()> {
	match &body.recipients {
		Some(recipients) if recipients.len() > MAX_RECIPIENTS => Err(ApiError::validation(
			"body",
			vec![field_error(
				"/recipients",
				format!("Expected array length to be less or equal to {MAX_RECIPIENTS}"),
			)],
		)),
		_ => Ok(()),
	}
}

/// `dkimRecord.name.replace(/\._domainkey.*$/, "")`.
pub fn selector_from_name(name: &str) -> String {
	DOMAINKEY_SUFFIX.replace(name, "").into_owned()
}

/// `getDkimKeyController`.
pub async fn get_dkim_key_controller(
	state: &AppState,
	domain_name: &str,
	organization_id: &str,
	recipients: &[String],
) -> ApiResult<DkimKeyResponse> {
	tracing::info!("[DKIM-KEY] Querying domain: {domain_name} (Org: {organization_id})");

	let domain_record = db::dkim_domain(&state.db, domain_name, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let Some(domain_record) = domain_record else {
		tracing::warn!("[DKIM-KEY] Domain NOT FOUND: {domain_name}");
		return Err(errors::kumomta::domain_not_found(domain_name));
	};

	// Relay domains route even mid re-verify (status "verifying"/"pending"):
	// the send was already checked upstream, and falling through here would
	// send from Reloop IPs instead of the customer's server.
	let relay_routable =
		domain_record.smtp_provider_id.is_some() && domain_record.status != "suspended";

	if domain_record.status != "active" && !relay_routable {
		tracing::warn!(
			"[DKIM-KEY] Domain found but NOT ACTIVE: {domain_name} (Status: {})",
			domain_record.status
		);
		return Err(errors::kumomta::domain_not_active(domain_name));
	}

	let dkim_record = db::dkim_record(&state.db, &domain_record.id)
		.await
		.map_err(ApiError::internal)?;

	// Routing piggybacks on this org-scoped lookup so KumoMTA never trusts a
	// provider id supplied by the sender.
	let smtp_provider_id = domain_record.smtp_provider_id;

	// Relay domains may have no Reloop DNS at all; only sign with our key
	// when the customer actually published it, otherwise the signature
	// would fail.
	if let Some(smtp_provider_id) = &smtp_provider_id
		&& dkim_record.as_ref().map(|r| r.status.as_str()) != Some("active")
	{
		// Relay domains leave from the customer's server, never our IPs.
		return Ok(DkimKeyResponse {
			selector: None,
			private_key: None,
			smtp_provider_id: Some(smtp_provider_id.clone()),
			egress: Egress::shared(),
		});
	}

	let Some(dkim_record) = dkim_record else {
		return Err(errors::kumomta::dkim_key_not_found(domain_name));
	};
	let Some(private_key) = dkim_record.private_key.filter(|key| !key.is_empty()) else {
		return Err(errors::kumomta::dkim_key_not_found(domain_name));
	};

	let selector = selector_from_name(&dkim_record.name);
	let egress = if smtp_provider_id.is_some() {
		Egress::shared()
	} else {
		resolve_egress(state, organization_id, recipients).await
	};

	Ok(DkimKeyResponse {
		selector: Some(selector),
		private_key: Some(private_key),
		smtp_provider_id,
		egress,
	})
}
