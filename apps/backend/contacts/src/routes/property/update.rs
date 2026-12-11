//! `PATCH /v1/properties/{contact_property_id}`: change a property's
//! fallback value (the only editable field).

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use serde_json::Value;

use super::{COLUMNS, PropertyResponse, PropertyRow, UPDATE_LIMIT, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{Audited, Call, Problems, body_object, now, webhook_events},
	},
	state::AppState,
};

/// `{fallbackValue: string | null}`, required.
pub fn body(body: Option<&Value>) -> ApiResult<Option<String>> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let value = match map.get("fallbackValue") {
		None => {
			problems.add("/fallbackValue", "is required");
			None
		}
		Some(Value::Null) => None,
		Some(Value::String(v)) if reloop_service::email_address::js_length(v) <= 255 => {
			Some(v.clone())
		}
		// The column is varchar(255); TS answered 500.
		Some(Value::String(_)) => {
			problems.add("/fallbackValue", "must be at most 255 characters");
			None
		}
		Some(_) => {
			problems.add("/fallbackValue", "must be a string or null");
			None
		}
	};
	problems.finish("body", value)
}

/// Update Contact Property
///
/// Update the fallback value of a property
#[utoipa::path(
	patch,
	path = "/v1/properties/{contact_property_id}",
	tag = "Contact Properties",
	operation_id = "patchApiContactsV1PropertiesByContact_property_id",
	params(("contact_property_id" = String, Path, description = "Property ID to update")),
	request_body(content = Object, description = "fallbackValue (string or null)"),
	responses(
		(status = 200, body = PropertyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_property(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(property_id): Path<String>,
	bytes: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&bytes)?;
		let fallback = body(json.as_ref())?;
		call.require_full_access().await?;
		call.limit(&UPDATE_LIMIT).await?;
		let row: Option<PropertyRow> = sqlx::query_as(&format!(
			"UPDATE contact_property SET default_value = $3, updated_at = $4
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
			 RETURNING {COLUMNS}"
		))
		.bind(&property_id)
		.bind(call.org())
		.bind(&fallback)
		.bind(now())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(row) = row else {
			return Err(errors::property_not_found(&property_id));
		};
		Ok(Audited::new(PropertyResponse::new(
			&row,
			Some(webhook_events::PROPERTY_UPDATE),
		)))
	}
	.await;
	call.respond_audited(audit("updated"), result)
}
