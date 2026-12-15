//! `DELETE /v1/{domain_id}` (TS: `routes/domain/delete-domain/*`).
//! Route limit `route_limit::DELETE`; audit `audit::DELETED`.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events};
use serde_json::json;

use super::{
	db,
	models::DomainResponse,
	respond::{self, Audited},
};
use crate::{
	audit::{self, RequestInfo},
	errors, route_limit,
	shared::rows::{find_domain_with_records, now},
	state::AppState,
};

/// `DOMAIN_DELETE_WEBHOOK_EVENT.id`.
pub const DOMAIN_DELETE_EVENT: &str = "domain.delete";

/// Delete Domain
///
/// Deletes a domain and all its associated data
#[utoipa::path(
	delete,
	path = "/v1/{domain_id}",
	tag = "Domains",
	operation_id = "deleteApiDomainV1ByDomain_id",
	params(("domain_id" = String, Path)),
	responses(
		(status = 200, body = DomainResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn delete_domain(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(domain_id): Path<String>,
) -> Response {
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	respond::limited(
		&state,
		&ctx,
		&request,
		None,
		&audit::DELETED,
		StatusCode::OK,
		&route_limit::DELETE,
		async {
			let result = delete_domain_controller(&state, &domain_id, &organization_id).await;
			if result.is_err() {
				tracing::error!("Error deleting domain");
			}
			result
		},
	)
	.await
}

/// `deleteDomainController`: soft-deletes the domain and its DNS records.
pub async fn delete_domain_controller(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<Audited<DomainResponse>> {
	let Some(found) = find_domain_with_records(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		tracing::warn!("Domain not found for deletion");
		return Err(errors::domain::domain_not_found(domain_id));
	};

	let now = now();
	if db::soft_delete_domain(&state.db, domain_id, now)
		.await
		.map_err(ApiError::internal)?
		== 0
	{
		tracing::warn!("Failed to delete domain");
		return Err(errors::domain::database_error("Failed to delete domain"));
	}
	db::soft_delete_dns_records(&state.db, domain_id, now)
		.await
		.map_err(ApiError::internal)?;

	let mut row = found.domain;
	row.deleted_at = Some(now);
	row.updated_at = now;
	let records: Vec<_> = found
		.dns_records
		.into_iter()
		.map(|mut record| {
			record.deleted_at = Some(now);
			record.updated_at = now;
			record
		})
		.collect();

	let mut body = DomainResponse::base(&row, &records).with_row_extras(&row);
	body.event = Some(DOMAIN_DELETE_EVENT.into());
	// The hook recorded the response body (normalized in place).
	let raw = serde_json::to_value(&body).map_err(ApiError::internal)?;

	state
		.bus
		.publish(
			events::DOMAIN_DELETED,
			&json!({ "domainId": domain_id, "domain": row.domain, "organizationId": organization_id }),
		)
		.await
		.map_err(ApiError::internal)?;

	Ok(Audited { body, raw })
}
