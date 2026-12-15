//! `DELETE /v1/smtp-providers/{provider_id}` (TS: `routes/smtp-provider/delete-smtp-provider/*`).
//! Re-verifies fallback domains through `crate::routes::verify::service::verify_dns_record`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, models::DeleteResponse, provider::find_org_smtp_provider};
use crate::{routes::verify::service::verify_dns_record, state::AppState};

/// `deleteSmtpProviderController`: domains that only existed for this
/// relay (no Reloop DKIM record) are soft-deleted with it. Domains with
/// Reloop DNS fall back to direct delivery (FK set null) and are
/// re-checked on their next send.
pub(super) async fn delete(
	state: &AppState,
	organization_id: &str,
	provider_id: &str,
) -> ApiResult<DeleteResponse> {
	find_org_smtp_provider(&state.db, organization_id, provider_id).await?;

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let fallback = db::delete_provider(&mut tx, organization_id, provider_id)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	// Start DNS verification so those domains become active again on their own.
	for id in &fallback {
		if let Err(error) = verify_dns_record(state, id, organization_id).await {
			tracing::warn!(
				"Re-verify after SMTP provider delete failed for {id}: {}",
				error.body.message
			);
		}
	}

	Ok(DeleteResponse {
		object: "smtp_provider",
		id: provider_id.to_string(),
		deleted: true,
	})
}

/// Delete SMTP provider
///
/// Deletes a relay. Domains created only for it are removed; domains with Reloop DNS go back to sending through Reloop.
#[utoipa::path(
	delete,
	path = "/v1/smtp-providers/{provider_id}",
	tag = "SMTP Providers",
	operation_id = "deleteApiDomainV1Smtp-providersByProvider_id",
	params(("provider_id" = String, Path)),
	responses(
		(status = 200, body = DeleteResponse),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn delete_smtp_provider(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	Path(provider_id): Path<String>,
) -> ApiResult<Json<DeleteResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	delete(&state, organization_id, &provider_id)
		.await
		.map(Json)
}
