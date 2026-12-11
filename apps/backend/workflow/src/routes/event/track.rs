//! `POST /v1/events/track`: fire a custom event for a contact. Validates its
//! properties, resolves (or creates) the contact and enrolls it in every
//! active automation the event triggers. Unrelated to outbound webhooks.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::ApiResult;

use crate::{
	access::FullAccess,
	audit::RequestInfo,
	contact::{self, ContactInput, Resolved},
	custom_event::{
		key::ensure_trigger_prefix,
		properties::{PropertyDef, PropertyType, validate_track_properties},
	},
	db, engine, errors,
	models::{TrackBody, TrackResponse},
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Track event
///
/// Fires a workflow-only custom event: validates properties and enrolls matching automations. Pass email to create the contact if it does not exist. Not related to outbound webhooks.
#[utoipa::path(
	post,
	path = "/v1/events/track",
	tag = "Events",
	operation_id = "postApiWorkflowV1EventsTrack",
	request_body = TrackBody,
	responses(
		(status = 200, body = TrackResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn track_event(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::track(body.as_ref())?;
		track(&state, &access, input).await
	}
	.await;
	call.respond(result)
}

async fn track(state: &AppState, access: &FullAccess, body: TrackBody) -> ApiResult<TrackResponse> {
	let organization_id = access.organization_id();
	let key = ensure_trigger_prefix(&body.event);
	let event = db::find_event_by_key(&state.db, organization_id, &key)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::event_not_found(&key))?;
	let defs: Vec<PropertyDef> =
		db::properties_for(&state.db, organization_id, std::slice::from_ref(&event.id))
			.await
			.map_err(internal)?
			.into_iter()
			.map(|row| PropertyDef {
				property_type: PropertyType::parse(&row.property_type)
					.unwrap_or(PropertyType::String),
				name: row.name,
				required: row.required,
				default_value: row.default_value,
			})
			.collect();
	let properties = validate_track_properties(&defs, body.properties.as_ref())
		.map_err(errors::invalid_properties)?;

	let resolved = contact::resolve_or_create(
		state,
		ContactInput {
			organization_id,
			user_id: &access.0.user_id,
			contact_id: body.contact_id.as_deref(),
			email: body.email.as_deref(),
			first_name: body.first_name.as_deref(),
			last_name: body.last_name.as_deref(),
		},
	)
	.await
	.map_err(internal)?;
	let (contact, created) = match resolved {
		Resolved::Found { contact, created } => (contact, created),
		Resolved::Required => return Err(errors::event_contact_required()),
		Resolved::NotFound => return Err(errors::event_contact_not_found()),
	};

	let enrollments = engine::enroll_matching(
		state,
		organization_id,
		&contact.id,
		&event.key,
		properties.clone(),
	)
	.await
	.map_err(|e| internal(format!("{e:#}")))?;

	Ok(TrackResponse {
		success: true,
		event_id: event.id,
		event_key: event.key,
		contact_id: contact.id,
		contact_created: created,
		enrollments,
		properties,
	})
}
