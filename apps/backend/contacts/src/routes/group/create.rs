//! `POST /v1/groups/create`.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{audit::RequestInfo, auth::Auth};

use super::{COLUMNS, CREATE_LIMIT, GroupEvent, GroupResponse, GroupRow, audit};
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

/// Create Group
///
/// Creates a new group for the organization
#[utoipa::path(
	post,
	path = "/v1/groups/create",
	tag = "Groups",
	operation_id = "postApiContactsV1GroupsCreate",
	request_body(content = Object, description = "name (1 to 50 characters)"),
	responses(
		(status = 201, body = GroupResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	bytes: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&bytes)?;
		let map = body_object(json.as_ref())?;
		let mut problems = Problems::default();
		let name = req_string(&mut problems, map, "name", Len::between(1, 50));
		let name = problems.finish("body", name.unwrap_or_default())?;
		call.require_full_access().await?;
		call.limit(&CREATE_LIMIT).await?;
		let organization_id = call.org();

		let exists: bool = sqlx::query_scalar(
			r#"SELECT EXISTS (SELECT 1 FROM "group"
			   WHERE name = $1 AND organization_id = $2 AND deleted_at IS NULL)"#,
		)
		.bind(&name)
		.bind(organization_id)
		.fetch_one(&state.db)
		.await
		.map_err(errors::database)?;
		if exists {
			return Err(errors::group_already_exists(&name));
		}
		let row: GroupRow = sqlx::query_as(&format!(
			r#"INSERT INTO "group" (id, name, organization_id, user_id, created_at, updated_at)
			 VALUES ($1, $2, $3, $4, $5, $5) RETURNING {COLUMNS}"#
		))
		.bind(format!("grp_{}", cuid2::create_id()))
		.bind(&name)
		.bind(organization_id)
		.bind(call.user_id())
		.bind(now())
		.fetch_one(&state.db)
		.await
		.map_err(errors::database)?;
		publish(
			&state,
			bus_events::CONTACT_GROUP_CREATED,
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
			Some(webhook_events::GROUP_CREATE),
		)))
	}
	.await;
	call.respond_audited(audit("created"), result)
}
