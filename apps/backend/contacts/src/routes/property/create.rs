//! `POST /v1/properties/create`: define a property, or restore a deleted
//! one with the same name.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use serde_json::Value;

use super::{COLUMNS, CREATE_LIMIT, PropertyResponse, PropertyRow, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Audited, Call, Len, Problems, body_object, now, opt_string, req_enum, req_string,
			webhook_events,
		},
	},
	state::AppState,
};

/// The column is `varchar(255)`; TS had no bound and answered 500.
const FALLBACK_MAX_LENGTH: usize = 255;

pub struct CreateProperty {
	pub name: String,
	pub kind: &'static str,
	pub fallback_value: Option<String>,
}

pub fn body(body: Option<&Value>) -> ApiResult<CreateProperty> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let name = req_string(&mut problems, map, "name", Len::between(1, 255));
	let kind = req_enum(&mut problems, map, "type", &["string", "number"]);
	let fallback_value = opt_string(
		&mut problems,
		map,
		"fallbackValue",
		Len::max(FALLBACK_MAX_LENGTH),
	);
	problems.finish(
		"body",
		CreateProperty {
			name: name.unwrap_or_default(),
			kind: kind.unwrap_or("string"),
			fallback_value,
		},
	)
}

/// Create Contact Property
///
/// Create a new custom property for contacts in the organization
#[utoipa::path(
	post,
	path = "/v1/properties/create",
	tag = "Contact Properties",
	operation_id = "postApiContactsV1PropertiesCreate",
	request_body(content = Object, description = "name, type (string or number), fallbackValue"),
	responses(
		(status = 200, body = PropertyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_property(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	bytes: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&bytes)?;
		let input = body(json.as_ref())?;
		call.require_full_access().await?;
		call.limit(&CREATE_LIMIT).await?;
		create(&state.db, call.org(), call.user_id(), input)
			.await
			.map(Audited::new)
	}
	.await;
	call.respond_audited(audit("created"), result)
}

pub async fn create(
	db: &sqlx::PgPool,
	organization_id: &str,
	user_id: &str,
	input: CreateProperty,
) -> ApiResult<PropertyResponse> {
	let existing: Option<(String, bool)> = sqlx::query_as(
		"SELECT id, deleted_at IS NOT NULL FROM contact_property
		 WHERE property_name = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(&input.name)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;
	// `fallbackValue || null`
	let fallback = input.fallback_value.filter(|v| !v.is_empty());
	let now = now();
	let row: PropertyRow = match existing {
		Some((_, false)) => return Err(errors::property_already_exists(&input.name)),
		Some((id, true)) => sqlx::query_as(&format!(
			"UPDATE contact_property SET deleted_at = NULL, property_type = $2::property_type,
			   default_value = $3, updated_at = $4
			 WHERE id = $1 RETURNING {COLUMNS}"
		))
		.bind(id)
		.bind(input.kind)
		.bind(&fallback)
		.bind(now)
		.fetch_one(db)
		.await
		.map_err(errors::database)?,
		None => sqlx::query_as(&format!(
			"INSERT INTO contact_property
			   (id, property_name, property_type, default_value, organization_id, user_id, created_at, updated_at)
			 VALUES ($1, $2, $3::property_type, $4, $5, $6, $7, $7)
			 RETURNING {COLUMNS}"
		))
		.bind(format!("cp_{}", cuid2::create_id()))
		.bind(&input.name)
		.bind(input.kind)
		.bind(&fallback)
		.bind(organization_id)
		.bind(user_id)
		.bind(now)
		.fetch_one(db)
		.await
		.map_err(|e| {
			// A concurrent create of the same name (TS answered 500).
			if errors::is_unique_violation(&e) {
				errors::property_already_exists(&input.name)
			} else {
				errors::database(e)
			}
		})?,
	};
	Ok(PropertyResponse::new(
		&row,
		Some(webhook_events::PROPERTY_CREATE),
	))
}
