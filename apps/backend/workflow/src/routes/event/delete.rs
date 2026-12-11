//! `DELETE /v1/events/{event_id}`: soft delete.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::ApiResult;

use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	db, errors,
	models::DeleteResponse,
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Delete event
///
/// Soft-deletes a custom event definition
#[utoipa::path(
	delete,
	path = "/v1/events/{event_id}",
	tag = "Events",
	operation_id = "deleteApiWorkflowV1EventsByEvent_id",
	params(("event_id" = String, Path, description = "Event ID (evt_...)")),
	responses(
		(status = 200, body = DeleteResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_event(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(event_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = delete(&state, access.organization_id(), &event_id).await;
	call.respond_audited(&audit::CUSTOM_EVENT, "deleted", StatusCode::OK, result)
}

async fn delete(state: &AppState, organization_id: &str, id: &str) -> ApiResult<DeleteResponse> {
	validate::path_id("event_id", id)?;
	if !db::delete_event(&state.db, id, organization_id)
		.await
		.map_err(internal)?
	{
		return Err(errors::event_not_found(id));
	}
	Ok(DeleteResponse {
		success: true,
		id: id.to_string(),
	})
}
