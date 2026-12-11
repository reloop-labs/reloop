//! `/v1/channels/*`: subscription channels (topics contacts opt in to or
//! out of). Each route has a per-organization limit, as in TS.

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
	routes::contact::shared::{Audit, CHANNEL, iso},
	state::AppState,
};

const fn limit(namespace: &'static str, max: i64) -> RouteLimit {
	RouteLimit {
		namespace,
		max,
		window_seconds: 60,
	}
}

pub const CREATE_LIMIT: RouteLimit = limit("create-channel", 30);
pub const GET_LIMIT: RouteLimit = limit("get-channel", 60);
pub const LIST_LIMIT: RouteLimit = limit("list-channels", 60);
pub const UPDATE_LIMIT: RouteLimit = limit("update-channel", 30);
pub const DELETE_LIMIT: RouteLimit = limit("delete-channel", 30);

const fn audit(action: &'static str) -> Audit {
	Audit {
		resource: &CHANNEL,
		action,
		success_status: 200,
	}
}

pub const COLUMNS: &str = "id, name, description, default_subscription::text AS default_subscription, \
	visibility::text AS visibility, created_at, updated_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChannelRow {
	pub id: String,
	pub name: String,
	pub description: Option<String>,
	pub default_subscription: String,
	pub visibility: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// `channelResponse`: `object` and `event` absent in list items (which
/// carry `subscriberCount`); `event` absent from Retrieve Channel.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChannelResponse {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub object: Option<&'static str>,
	pub id: String,
	pub name: String,
	pub description: Option<String>,
	/// `opt_in` or `opt_out`.
	pub default_subscription: String,
	/// `private` or `public`.
	pub visibility: String,
	pub created_at: String,
	pub updated_at: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub subscriber_count: Option<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event: Option<&'static str>,
}

impl ChannelResponse {
	pub fn new(row: &ChannelRow, object: bool, event: Option<&'static str>) -> Self {
		Self {
			object: object.then_some("channel"),
			id: row.id.clone(),
			name: row.name.clone(),
			description: row.description.clone(),
			default_subscription: row.default_subscription.clone(),
			visibility: row.visibility.clone(),
			created_at: iso(&row.created_at),
			updated_at: iso(&row.updated_at),
			subscriber_count: None,
			event,
		}
	}
}

pub const SUBSCRIPTIONS: [&str; 2] = ["opt_in", "opt_out"];
pub const VISIBILITIES: [&str; 2] = ["private", "public"];
pub const DESCRIPTION_MAX_LENGTH: usize = 1000;

/// Paths relative to `/v1/channels`, where `routes::router` nests this.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/create", post(create::create_channel))
		.route("/list", get(list::list_channels))
		.route(
			"/{channel_id}",
			get(get::get_channel)
				.patch(update::update_channel)
				.delete(delete::delete_channel),
		)
}

#[derive(OpenApi)]
#[openapi(paths(
	create::create_channel,
	get::get_channel,
	list::list_channels,
	update::update_channel,
	delete::delete_channel,
))]
struct ChannelDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
	ChannelDoc::openapi()
}
