//! `DELETE /v1/groups/{group_id}`: soft-delete a group.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth};
use serde::Serialize;
use utoipa::ToSchema;

use super::{DELETE_LIMIT, GroupEvent, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{Audited, Call, bus_events, now, publish, webhook_events},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DeleteGroupResponse {
	pub object: &'static str,
	pub success: bool,
	pub id: String,
	pub name: String,
	pub event: &'static str,
}

/// Delete Group
///
/// Delete group based on group id
#[utoipa::path(
	delete,
	path = "/v1/groups/{group_id}",
	tag = "Groups",
	operation_id = "deleteApiContactsV1GroupsByGroup_id",
	params(("group_id" = String, Path)),
	responses(
		(status = 200, body = DeleteGroupResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		call.require_full_access().await?;
		call.limit(&DELETE_LIMIT).await?;
		let organization_id = call.org();
		let deleted: Option<(String, String)> = sqlx::query_as(
			r#"UPDATE "group" SET deleted_at = $3, updated_at = $3
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
			 RETURNING id, name"#,
		)
		.bind(&group_id)
		.bind(organization_id)
		.bind(now())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some((id, name)) = deleted else {
			return Err(errors::group_not_found(&group_id));
		};
		publish(
			&state,
			bus_events::CONTACT_GROUP_DELETED,
			&GroupEvent {
				organization_id,
				group_id: &id,
				name: &name,
			},
		)
		.await;
		Ok(Audited::new(DeleteGroupResponse {
			object: "contact_group",
			success: true,
			id,
			name,
			event: webhook_events::GROUP_DELETE,
		}))
	}
	.await;
	call.respond_audited(audit("deleted"), result)
}
