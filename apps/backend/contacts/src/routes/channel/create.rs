//! `POST /v1/channels/create`.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{audit::RequestInfo, auth::Auth};

use super::{
	COLUMNS, CREATE_LIMIT, ChannelResponse, ChannelRow, DESCRIPTION_MAX_LENGTH, SUBSCRIPTIONS,
	VISIBILITIES, audit,
};
use crate::{
	routes::contact::{
		errors,
		shared::{
			Audited, Call, Len, Problems, body_object, now, opt_enum, opt_string, req_string,
			webhook_events,
		},
	},
	state::AppState,
};

/// Create Channel
///
/// Creates a new channel for the organization
#[utoipa::path(
	post,
	path = "/v1/channels/create",
	tag = "Channels",
	operation_id = "postApiContactsV1ChannelsCreate",
	request_body(content = Object, description = "name, description, defaultSubscription (opt_in), visibility (private)"),
	responses(
		(status = 201, body = ChannelResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_channel(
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
		let name = req_string(&mut problems, map, "name", Len::between(1, 255));
		let description = opt_string(
			&mut problems,
			map,
			"description",
			Len::max(DESCRIPTION_MAX_LENGTH),
		);
		let default_subscription =
			opt_enum(&mut problems, map, "defaultSubscription", &SUBSCRIPTIONS);
		let visibility = opt_enum(&mut problems, map, "visibility", &VISIBILITIES);
		let name = problems.finish("body", name.unwrap_or_default())?;
		call.require_full_access().await?;
		call.limit(&CREATE_LIMIT).await?;
		let organization_id = call.org();

		let exists: bool = sqlx::query_scalar(
			"SELECT EXISTS (SELECT 1 FROM channel
			   WHERE name = $1 AND organization_id = $2 AND deleted_at IS NULL)",
		)
		.bind(&name)
		.bind(organization_id)
		.fetch_one(&state.db)
		.await
		.map_err(errors::database)?;
		if exists {
			return Err(errors::channel_already_exists(&name));
		}
		let row: ChannelRow = sqlx::query_as(&format!(
			"INSERT INTO channel
			   (id, name, description, organization_id, user_id, default_subscription, visibility,
			    created_at, updated_at)
			 VALUES ($1, $2, $3, $4, $5, $6::default_subscription, $7::visibility, $8, $8)
			 RETURNING {COLUMNS}"
		))
		.bind(format!("chn_{}", cuid2::create_id()))
		.bind(&name)
		.bind(&description)
		.bind(organization_id)
		.bind(call.user_id())
		.bind(default_subscription.unwrap_or("opt_in"))
		.bind(visibility.unwrap_or("private"))
		.bind(now())
		.fetch_one(&state.db)
		.await
		.map_err(errors::database)?;
		Ok(Audited::new(ChannelResponse::new(
			&row,
			true,
			Some(webhook_events::CHANNEL_CREATE),
		)))
	}
	.await;
	call.respond_audited(audit("created"), result)
}
