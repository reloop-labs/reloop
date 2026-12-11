//! `DELETE /v1/automations/{automation_id}`: soft delete (also pauses it, so
//! runs in progress cancel at their next step).

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::ApiResult;

use super::{failed, require_automation_exists};
use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	db, engine, errors,
	models::DeleteResponse,
	routes::Call,
	state::AppState,
};

/// Delete automation
///
/// Soft-deletes an automation workflow
#[utoipa::path(
	delete,
	path = "/v1/automations/{automation_id}",
	tag = "Automations",
	operation_id = "deleteApiWorkflowV1AutomationsByAutomation_id",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	responses(
		(status = 200, body = DeleteResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = delete(&state, access.organization_id(), &automation_id).await;
	call.respond_audited(&audit::AUTOMATION, "deleted", StatusCode::OK, result)
}

async fn delete(state: &AppState, organization_id: &str, id: &str) -> ApiResult<DeleteResponse> {
	require_automation_exists(state, id, organization_id).await?;
	let deleted = db::delete_automation(&state.db, id, organization_id)
		.await
		.map_err(|e| failed("Error deleting automation", e, || errors::delete_failed(id)))?;
	if !deleted {
		return Err(errors::automation_not_found(id));
	}
	if let Err(error) = engine::on_pause(state, organization_id, id).await {
		tracing::error!(automation_id = id, error = %format!("{error:#}"), "Pause hook failed");
	}
	Ok(DeleteResponse {
		success: true,
		id: id.to_string(),
	})
}
