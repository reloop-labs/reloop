//! `/v1/properties/*`: the organization's custom contact property
//! definitions. Each route has a per-organization limit, as in TS.

pub mod create;
pub mod delete;
pub mod list;
pub mod update;

use axum::{
	Router,
	routing::{get, patch, post},
};
use chrono::NaiveDateTime;
use reloop_service::middleware::route_limit::RouteLimit;
use serde::Serialize;
use utoipa::{OpenApi, ToSchema};

use crate::{
	routes::contact::shared::{Audit, PROPERTY, iso},
	state::AppState,
};

const fn limit(namespace: &'static str, max: i64) -> RouteLimit {
	RouteLimit {
		namespace,
		max,
		window_seconds: 60,
	}
}

pub const CREATE_LIMIT: RouteLimit = limit("create-property", 30);
pub const LIST_LIMIT: RouteLimit = limit("list-properties", 60);
pub const UPDATE_LIMIT: RouteLimit = limit("update-property", 30);
pub const DELETE_LIMIT: RouteLimit = limit("delete-property", 30);

const fn audit(action: &'static str) -> Audit {
	Audit {
		resource: &PROPERTY,
		action,
		success_status: 200,
	}
}

pub const COLUMNS: &str = "id, property_name, property_type::text AS property_type, default_value, created_at, updated_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PropertyRow {
	pub id: String,
	pub property_name: String,
	pub property_type: String,
	pub default_value: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// `propertyResponse` (`object` and `event` absent in list items).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PropertyResponse {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub object: Option<&'static str>,
	pub id: String,
	pub property_name: String,
	/// `string` or `number`.
	pub property_type: String,
	pub default_value: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event: Option<&'static str>,
}

impl PropertyResponse {
	pub fn new(row: &PropertyRow, event: Option<&'static str>) -> Self {
		Self {
			object: event.map(|_| "contact_property"),
			id: row.id.clone(),
			property_name: row.property_name.clone(),
			property_type: row.property_type.clone(),
			default_value: row.default_value.clone(),
			created_at: iso(&row.created_at),
			updated_at: iso(&row.updated_at),
			event,
		}
	}
}

/// Paths relative to `/v1/properties`, where `routes::router` nests this.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/create", post(create::create_property))
		.route("/list", get(list::list_properties))
		.route(
			"/{contact_property_id}",
			patch(update::update_property).delete(delete::delete_property),
		)
}

#[derive(OpenApi)]
#[openapi(paths(
	create::create_property,
	list::list_properties,
	update::update_property,
	delete::delete_property,
))]
struct PropertyDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
	PropertyDoc::openapi()
}
