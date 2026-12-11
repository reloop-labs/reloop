//! `GET /v1/automations`: the organization's automations, most recently
//! updated first.

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	response::Response,
};
use reloop_service::ApiResult;

use crate::{
	access::FullAccess,
	audit::RequestInfo,
	db,
	models::{AutomationListResponse, AutomationResponse},
	routes::{Call, internal, query},
	state::AppState,
	validate::{self, ListParams},
};

/// List automations
///
/// Lists automation workflows for the active organization
#[utoipa::path(
	get,
	path = "/v1/automations/",
	tag = "Automations",
	operation_id = "getApiWorkflowV1Automations",
	params(crate::models::ListQueryDoc),
	responses(
		(status = 200, body = AutomationListResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_automations(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = async {
		let page = validate::list_query(&query(params)?)?;
		list(&state, access.organization_id(), page).await
	}
	.await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	organization_id: &str,
	page: validate::Page,
) -> ApiResult<AutomationListResponse> {
	let (rows, total) = tokio::try_join!(
		db::list_automations(&state.db, organization_id, page.limit, page.offset()),
		db::count_automations(&state.db, organization_id),
	)
	.map_err(internal)?;
	Ok(AutomationListResponse {
		automations: rows.iter().map(AutomationResponse::new).collect(),
		total,
		page: page.page,
		limit: page.limit,
	})
}
