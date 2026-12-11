//! `GET /v1/channels/{channel_id}`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth};

use super::{COLUMNS, ChannelResponse, ChannelRow, GET_LIMIT};
use crate::{
	routes::contact::{errors, shared::Call},
	state::AppState,
};

/// Retrieve Channel
///
/// Retrieves a specific channel by ID
#[utoipa::path(
	get,
	path = "/v1/channels/{channel_id}",
	tag = "Channels",
	operation_id = "getApiContactsV1ChannelsByChannel_id",
	params(("channel_id" = String, Path, description = "Channel ID")),
	responses(
		(status = 200, body = ChannelResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_channel(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(channel_id): Path<String>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		call.limit(&GET_LIMIT).await?;
		let row: Option<ChannelRow> = sqlx::query_as(&format!(
			"SELECT {COLUMNS} FROM channel
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"
		))
		.bind(&channel_id)
		.bind(call.org())
		.fetch_optional(&state.db)
		.await
		.map_err(errors::database)?;
		let Some(row) = row else {
			return Err(errors::channel_not_found(&channel_id));
		};
		// The schema of this route has no `event`, so the TS response had none.
		Ok(ChannelResponse::new(&row, true, None))
	}
	.await;
	call.respond(result)
}
