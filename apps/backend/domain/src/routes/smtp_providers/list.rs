//! `GET /v1/smtp-providers` (TS: `routes/smtp-provider/list-smtp-providers/*`).

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db,
	models::{ListResponse, Unauthorized},
	provider::{get_smtp_provider_limit, load_relay_domains, present_smtp_provider},
};
use crate::state::AppState;

/// List SMTP providers
///
/// Returns the organization's bring-your-own SMTP relays. Passwords are never returned.
#[utoipa::path(
	get,
	path = "/v1/smtp-providers",
	tag = "SMTP Providers",
	operation_id = "getApiDomainV1Smtp-providers",
	responses(
		(status = 200, body = ListResponse),
		(status = 403, body = Unauthorized),
	),
	security(("apiKey" = [])),
)]
pub async fn list_smtp_providers(
	Auth(ctx): Auth,
	State(state): State<AppState>,
) -> ApiResult<Json<ListResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let (rows, limit) = tokio::try_join!(
		async {
			db::list_in_org(&state.db, organization_id)
				.await
				.map_err(ApiError::internal)
		},
		get_smtp_provider_limit(&state.db, organization_id),
	)?;
	let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
	let domains = load_relay_domains(&state.db, &ids).await?;
	Ok(Json(ListResponse {
		object: "list",
		limit,
		items: rows
			.iter()
			.map(|row| present_smtp_provider(row, domains.get(&row.id).map(Vec::as_slice)))
			.collect(),
	}))
}
