//! `DELETE /v1/properties/{contact_property_id}`: soft-delete a property
//! definition. Contacts' values stay and come back if it is re-created.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth};
use serde::Serialize;
use utoipa::ToSchema;

use super::{DELETE_LIMIT, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{Audited, Call, now, webhook_events},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DeletePropertyResponse {
	pub object: &'static str,
	pub success: bool,
	pub id: String,
	pub name: String,
	pub event: &'static str,
}

/// Delete Contact Property
///
/// Soft delete a property by ID
#[utoipa::path(
	delete,
	path = "/v1/properties/{contact_property_id}",
	tag = "Contact Properties",
	operation_id = "deleteApiContactsV1PropertiesByContact_property_id",
	params(("contact_property_id" = String, Path, description = "Property ID to delete")),
	responses(
		(status = 200, body = DeletePropertyResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_property(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(property_id): Path<String>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		call.require_full_access().await?;
		call.limit(&DELETE_LIMIT).await?;
		let deleted: Option<(String, String)> = sqlx::query_as(
			"UPDATE contact_property SET deleted_at = $3, updated_at = $3
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
			 RETURNING id, property_name",
		)
		.bind(&property_id)
		.bind(call.org())
		.bind(now())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some((id, name)) = deleted else {
			return Err(errors::property_not_found(&property_id));
		};
		Ok(Audited::new(DeletePropertyResponse {
			object: "contact_property",
			success: true,
			id,
			name,
			event: webhook_events::PROPERTY_DELETE,
		}))
	}
	.await;
	call.respond_audited(audit("deleted"), result)
}
