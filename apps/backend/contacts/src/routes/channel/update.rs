//! `PATCH /v1/channels/{channel_id}`.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth, email_address::js_length};
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder};

use super::{
	COLUMNS, ChannelResponse, ChannelRow, DESCRIPTION_MAX_LENGTH, SUBSCRIPTIONS, UPDATE_LIMIT,
	VISIBILITIES, audit,
};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Audited, Call, Len, Problems, body_object, now, opt_enum, opt_string, webhook_events,
		},
	},
	state::AppState,
};

/// Update Channel
///
/// Updates an existing channel
#[utoipa::path(
	patch,
	path = "/v1/channels/{channel_id}",
	tag = "Channels",
	operation_id = "patchApiContactsV1ChannelsByChannel_id",
	params(("channel_id" = String, Path, description = "Channel ID")),
	request_body(content = Object, description = "name, description, visibility, defaultSubscription"),
	responses(
		(status = 200, body = ChannelResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_channel(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(channel_id): Path<String>,
	bytes: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&bytes)?;
		let map = body_object(json.as_ref())?;
		let mut problems = Problems::default();
		let name = opt_string(&mut problems, map, "name", Len::between(1, 255));
		// `string | null`, but the route mapped null to "leave unchanged".
		let description = match map.get("description") {
			None | Some(Value::Null) => None,
			Some(Value::String(d)) if js_length(d) <= DESCRIPTION_MAX_LENGTH => Some(d.clone()),
			Some(Value::String(_)) => {
				problems.add(
					"/description",
					format!("must be at most {DESCRIPTION_MAX_LENGTH} characters"),
				);
				None
			}
			Some(_) => {
				problems.add("/description", "must be a string or null");
				None
			}
		};
		let visibility = opt_enum(&mut problems, map, "visibility", &VISIBILITIES);
		let default_subscription =
			opt_enum(&mut problems, map, "defaultSubscription", &SUBSCRIPTIONS);
		problems.finish("body", ())?;
		call.require_full_access().await?;
		call.limit(&UPDATE_LIMIT).await?;
		let organization_id = call.org();

		let current: Option<String> = sqlx::query_scalar(
			"SELECT name FROM channel WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
		)
		.bind(&channel_id)
		.bind(organization_id)
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(current) = current else {
			return Err(errors::channel_not_found(&channel_id));
		};
		if let Some(name) = name.as_deref().filter(|n| *n != current) {
			let taken: bool = sqlx::query_scalar(
				"SELECT EXISTS (SELECT 1 FROM channel
				   WHERE name = $1 AND organization_id = $2 AND deleted_at IS NULL)",
			)
			.bind(name)
			.bind(organization_id)
			.fetch_one(&state.db)
			.await
			.map_err(errors::database)?;
			if taken {
				return Err(errors::channel_already_exists(name));
			}
		}

		let mut qb = QueryBuilder::<Postgres>::new("UPDATE channel SET updated_at = ");
		qb.push_bind(now());
		if let Some(name) = name {
			qb.push(", name = ").push_bind(name);
		}
		if let Some(description) = description {
			qb.push(", description = ").push_bind(description);
		}
		if let Some(visibility) = visibility {
			qb.push(", visibility = ")
				.push_bind(visibility)
				.push("::visibility");
		}
		if let Some(default_subscription) = default_subscription {
			qb.push(", default_subscription = ")
				.push_bind(default_subscription)
				.push("::default_subscription");
		}
		qb.push(" WHERE id = ")
			.push_bind(channel_id.clone())
			.push(" AND organization_id = ")
			.push_bind(organization_id.to_string())
			.push(format!(" RETURNING {COLUMNS}"));
		let row: Option<ChannelRow> = qb
			.build_query_as()
			.fetch_optional(&state.db)
			.await
			.map_err(errors::database)?;
		let Some(row) = row else {
			return Err(errors::channel_not_found(&channel_id));
		};
		Ok(Audited::new(ChannelResponse::new(
			&row,
			true,
			Some(webhook_events::CHANNEL_UPDATE),
		)))
	}
	.await;
	call.respond_audited(audit("updated"), result)
}
