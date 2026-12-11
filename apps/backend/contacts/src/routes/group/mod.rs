//! `/v1/groups/*`: contact groups. Each route has a per-organization limit,
//! as in TS. Create, update and delete publish `contact.group.*`.

pub mod contacts;
pub mod create;
pub mod delete;
pub mod get;
pub mod list;
pub mod update;

use axum::{
	Router,
	routing::{get, post},
};
use chrono::NaiveDateTime;
use reloop_service::middleware::route_limit::RouteLimit;
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

use crate::{
	routes::contact::shared::{Audit, GROUP, iso},
	state::AppState,
};

const fn limit(namespace: &'static str, max: i64) -> RouteLimit {
	RouteLimit {
		namespace,
		max,
		window_seconds: 60,
	}
}

pub const CREATE_LIMIT: RouteLimit = limit("create-group", 30);
pub const GET_LIMIT: RouteLimit = limit("get-group", 60);
pub const LIST_LIMIT: RouteLimit = limit("list-groups", 60);
pub const UPDATE_LIMIT: RouteLimit = limit("update-group", 30);
pub const DELETE_LIMIT: RouteLimit = limit("delete-group", 30);
pub const CONTACTS_LIMIT: RouteLimit = limit("list-group-contacts", 60);

const fn audit(action: &'static str) -> Audit {
	Audit {
		resource: &GROUP,
		action,
		success_status: 200,
	}
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GroupRow {
	pub id: String,
	pub name: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

pub const COLUMNS: &str = "id, name, created_at, updated_at";

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreatedBy {
	pub id: String,
	pub name: String,
	pub email: String,
	pub image: Option<String>,
}

/// `groupResponse` (`object` and `event` absent in list items; `event`
/// absent from Retrieve Group, whose schema has none).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupResponse {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub object: Option<&'static str>,
	pub id: String,
	pub name: String,
	pub created_at: String,
	pub updated_at: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub created_by: Option<CreatedBy>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event: Option<&'static str>,
}

impl GroupResponse {
	pub fn new(row: &GroupRow, object: bool, event: Option<&'static str>) -> Self {
		Self {
			object: object.then_some("contact_group"),
			id: row.id.clone(),
			name: row.name.clone(),
			created_at: iso(&row.created_at),
			updated_at: iso(&row.updated_at),
			created_by: None,
			event,
		}
	}
}

/// `{organizationId, groupId, name}` of `contact.group.*`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupEvent<'a> {
	pub organization_id: &'a str,
	pub group_id: &'a str,
	pub name: &'a str,
}

/// Paths relative to `/v1/groups`, where `routes::router` nests this.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/create", post(create::create_group))
		.route("/list", get(list::list_groups))
		.route(
			"/{group_id}",
			get(get::get_group)
				.patch(update::update_group)
				.delete(delete::delete_group),
		)
		.route("/{group_id}/contacts", get(contacts::list_group_contacts))
}

#[derive(OpenApi)]
#[openapi(paths(
	create::create_group,
	get::get_group,
	list::list_groups,
	update::update_group,
	delete::delete_group,
	contacts::list_group_contacts,
))]
struct GroupDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
	GroupDoc::openapi()
}
