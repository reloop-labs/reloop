//! `GET /v1/events/{event_id}`: by id or by key.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::ApiResult;

use crate::{
	access::FullAccess,
	audit::RequestInfo,
	custom_event::key::ensure_trigger_prefix,
	db, errors,
	models::EventResponse,
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Get event
///
/// Retrieves an event by ID or key, including properties
#[utoipa::path(
	get,
	path = "/v1/events/{event_id}",
	tag = "Events",
	operation_id = "getApiWorkflowV1EventsByEvent_id",
	params(("event_id" = String, Path, description = "Event ID (evt_...) or key")),
	responses(
		(status = 200, body = EventResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_event(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(event_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = get(&state, access.organization_id(), &event_id).await;
	call.respond(result)
}

async fn get(state: &AppState, organization_id: &str, id_or_key: &str) -> ApiResult<EventResponse> {
	validate::path_id("event_id", id_or_key)?;
	let key = ensure_trigger_prefix(id_or_key);
	let row = db::find_event_by_id_or_key(&state.db, organization_id, id_or_key, &key)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::event_not_found(id_or_key))?;
	let properties = db::properties_for(&state.db, organization_id, std::slice::from_ref(&row.id))
		.await
		.map_err(internal)?;
	Ok(EventResponse::new(&row, &properties))
}
