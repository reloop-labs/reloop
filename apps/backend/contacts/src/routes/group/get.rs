//! `GET /v1/groups/{group_id}`: a group and who created it.

use axum::{
	extract::{Path, State},
	response::Response,
};
use chrono::NaiveDateTime;
use reloop_service::{audit::RequestInfo, auth::Auth};

use super::{CreatedBy, GET_LIMIT, GroupResponse, GroupRow};
use crate::{
	routes::contact::{errors, shared::Call},
	state::AppState,
};

#[derive(sqlx::FromRow)]
struct Joined {
	id: String,
	name: String,
	created_at: NaiveDateTime,
	updated_at: NaiveDateTime,
	user_id: Option<String>,
	user_name: Option<String>,
	user_email: Option<String>,
	user_image: Option<String>,
}

/// Retrieve Group
///
/// Returns group details based on group id
#[utoipa::path(
	get,
	path = "/v1/groups/{group_id}",
	tag = "Groups",
	operation_id = "getApiContactsV1GroupsByGroup_id",
	params(("group_id" = String, Path)),
	responses(
		(status = 200, body = GroupResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		call.limit(&GET_LIMIT).await?;
		let joined: Option<Joined> = sqlx::query_as(
			r#"SELECT g.id, g.name, g.created_at, g.updated_at,
			   u.id AS user_id, u.name AS user_name, u.email AS user_email, u.image AS user_image
			 FROM "group" g LEFT JOIN "user" u ON u.id = g.user_id
			 WHERE g.id = $1 AND g.organization_id = $2 AND g.deleted_at IS NULL"#,
		)
		.bind(&group_id)
		.bind(call.org())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(joined) = joined else {
			return Err(errors::group_not_found(&group_id));
		};
		let row = GroupRow {
			id: joined.id,
			name: joined.name,
			created_at: joined.created_at,
			updated_at: joined.updated_at,
		};
		// The schema of this route has no `event`, so the TS response had none.
		let mut response = GroupResponse::new(&row, true, None);
		if let (Some(id), Some(name), Some(email)) =
			(joined.user_id, joined.user_name, joined.user_email)
		{
			response.created_by = Some(CreatedBy {
				id,
				name,
				email,
				image: joined.user_image,
			});
		}
		Ok(response)
	}
	.await;
	call.respond(result)
}
