//! `PATCH /v1/events/{event_id}`: name, description and (a full replace of)
//! the property schema.

use axum::{
	body::Bytes,
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::ApiResult;

use super::dedupe_properties;
use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	db, errors, js,
	models::{EventResponse, Patch, UpdateEventBody},
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Update event
///
/// Updates name/description and optionally replaces the property schema
#[utoipa::path(
	patch,
	path = "/v1/events/{event_id}",
	tag = "Events",
	operation_id = "patchApiWorkflowV1EventsByEvent_id",
	params(("event_id" = String, Path, description = "Event ID (evt_...)")),
	request_body = UpdateEventBody,
	responses(
		(status = 200, body = EventResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_event(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(event_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		validate::path_id("event_id", &event_id)?;
		let body = call.json_body(&body)?;
		let input = validate::update_event(body.as_ref())?;
		update(&state, access.organization_id(), &event_id, input).await
	}
	.await;
	call.respond_audited(&audit::CUSTOM_EVENT, "updated", StatusCode::OK, result)
}

async fn update(
	state: &AppState,
	organization_id: &str,
	id: &str,
	body: UpdateEventBody,
) -> ApiResult<EventResponse> {
	if db::find_event(&state.db, organization_id, id)
		.await
		.map_err(internal)?
		.is_none()
	{
		return Err(errors::event_not_found(id));
	}
	let properties = body.properties.as_deref().map(dedupe_properties);
	let description = match &body.description {
		Patch::Absent => None,
		Patch::Null => Some(None),
		Patch::Value(text) => Some(Some(js::js_trim(text)).filter(|d| !d.is_empty())),
	};
	match db::update_event(
		&state.db,
		id,
		organization_id,
		body.name.as_deref().map(js::js_trim),
		description,
		properties.as_deref(),
	)
	.await
	{
		Ok(Some((row, properties))) => Ok(EventResponse::new(&row, &properties)),
		Ok(None) => Err(errors::event_not_found(id)),
		Err(error) => {
			tracing::error!(error = %error, "Error updating custom event");
			Err(errors::event_update_failed())
		}
	}
}
