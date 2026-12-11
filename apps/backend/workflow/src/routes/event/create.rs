//! `POST /v1/events`: a custom event and its property schema.

use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use reloop_service::ApiResult;

use super::dedupe_properties;
use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	custom_event::key::{ensure_trigger_prefix, is_valid_event_key, slugify_event_key_from_name},
	db::{self, NewEvent},
	errors, js,
	models::{CreateEventBody, EventResponse},
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Create event
///
/// Creates an org-defined workflow event with optional property schema. Used only as automation triggers — not webhooks.
#[utoipa::path(
	post,
	path = "/v1/events/",
	tag = "Events",
	operation_id = "postApiWorkflowV1Events",
	request_body = CreateEventBody,
	responses(
		(status = 201, body = EventResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_event(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::create_event(body.as_ref())?;
		create(&state, &access, input).await
	}
	.await;
	call.respond_audited(&audit::CUSTOM_EVENT, "created", StatusCode::CREATED, result)
}

async fn create(
	state: &AppState,
	access: &FullAccess,
	body: CreateEventBody,
) -> ApiResult<EventResponse> {
	let organization_id = access.organization_id();
	let name = js::js_trim(&body.name);
	let raw_key = body
		.key
		.as_deref()
		.map(js::js_trim)
		.filter(|k| !k.is_empty())
		.map_or_else(|| slugify_event_key_from_name(name), str::to_string);
	let key = ensure_trigger_prefix(&raw_key);
	if !is_valid_event_key(&key) {
		return Err(errors::invalid_key(&key));
	}
	if db::find_event_by_key(&state.db, organization_id, &key)
		.await
		.map_err(internal)?
		.is_some()
	{
		return Err(errors::key_exists(&key));
	}

	let properties = dedupe_properties(body.properties.as_deref().unwrap_or_default());
	let description = body
		.description
		.as_deref()
		.map(js::js_trim)
		.filter(|d| !d.is_empty());
	match db::insert_event(
		&state.db,
		NewEvent {
			organization_id,
			user_id: &access.0.user_id,
			name,
			key: &key,
			description,
		},
		&properties,
	)
	.await
	{
		Ok((row, properties)) => Ok(EventResponse::new(&row, &properties)),
		// Created concurrently, or a deleted event still holds the key
		// (`custom_event_unique_org_key` covers deleted rows too).
		Err(error) if db::is_unique_violation(&error) => Err(errors::key_exists(&key)),
		Err(error) => {
			tracing::error!(error = %error, "Error creating custom event");
			Err(errors::event_create_failed())
		}
	}
}
