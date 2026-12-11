//! `PATCH /v1/groups/{group_id}`: rename a group.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth};

use super::{COLUMNS, GroupEvent, GroupResponse, GroupRow, UPDATE_LIMIT, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Audited, Call, Len, Problems, body_object, bus_events, now, publish, req_string,
			webhook_events,
		},
	},
	state::AppState,
};

/// Update Group
///
/// Updates group name based on group id
#[utoipa::path(
	patch,
	path = "/v1/groups/{group_id}",
	tag = "Groups",
	operation_id = "patchApiContactsV1GroupsByGroup_id",
	params(("group_id" = String, Path)),
	request_body(content = Object, description = "name (1 to 255 characters)"),
	responses(
		(status = 200, body = GroupResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
	bytes: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&bytes)?;
		let map = body_object(json.as_ref())?;
		let mut problems = Problems::default();
		let name = req_string(&mut problems, map, "name", Len::between(1, 255));
		let name = problems.finish("body", name.unwrap_or_default())?;
		call.require_full_access().await?;
		call.limit(&UPDATE_LIMIT).await?;
		let organization_id = call.org();

		let current: Option<String> = sqlx::query_scalar(
			r#"SELECT name FROM "group" WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"#,
		)
		.bind(&group_id)
		.bind(organization_id)
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(current) = current else {
			return Err(errors::group_not_found(&group_id));
		};
		if name != current {
			let taken: bool = sqlx::query_scalar(
				r#"SELECT EXISTS (SELECT 1 FROM "group"
				   WHERE name = $1 AND organization_id = $2 AND id <> $3 AND deleted_at IS NULL)"#,
			)
			.bind(&name)
			.bind(organization_id)
			.bind(&group_id)
			.fetch_one(&state.db)
			.await
			.map_err(errors::database)?;
			if taken {
				return Err(errors::group_already_exists(&name));
			}
		}
		let row: Option<GroupRow> = sqlx::query_as(&format!(
			r#"UPDATE "group" SET name = $3, updated_at = $4
			 WHERE id = $1 AND organization_id = $2 RETURNING {COLUMNS}"#
		))
		.bind(&group_id)
		.bind(organization_id)
		.bind(&name)
		.bind(now())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(row) = row else {
			return Err(errors::group_not_found(&group_id));
		};
		publish(
			&state,
			bus_events::CONTACT_GROUP_UPDATED,
			&GroupEvent {
				organization_id,
				group_id: &row.id,
				name: &row.name,
			},
		)
		.await;
		Ok(Audited::new(GroupResponse::new(
			&row,
			true,
			Some(webhook_events::GROUP_UPDATE),
		)))
	}
	.await;
	call.respond_audited(audit("updated"), result)
}
