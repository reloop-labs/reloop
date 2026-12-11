//! `DELETE /v1/channels/{channel_id}`: soft-delete a channel and its
//! enrollments.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{audit::RequestInfo, auth::Auth};
use serde::Serialize;
use utoipa::ToSchema;

use super::{DELETE_LIMIT, audit};
use crate::{
	routes::contact::{
		errors,
		shared::{Audited, Call, now, webhook_events},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
pub struct DeleteChannelResponse {
	pub object: &'static str,
	pub success: bool,
	pub id: String,
	pub name: String,
	pub event: &'static str,
}

/// Delete Channel
///
/// Soft deletes a channel
#[utoipa::path(
	delete,
	path = "/v1/channels/{channel_id}",
	tag = "Channels",
	operation_id = "deleteApiContactsV1ChannelsByChannel_id",
	params(("channel_id" = String, Path, description = "Channel ID")),
	responses(
		(status = 200, body = DeleteChannelResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_channel(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(channel_id): Path<String>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		call.require_full_access().await?;
		call.limit(&DELETE_LIMIT).await?;
		let organization_id = call.org();
		let now = now();
		let mut tx = state.db.begin().await.map_err(errors::database)?;
		let deleted: Option<(String, String)> = sqlx::query_as(
			"UPDATE channel SET deleted_at = $3, updated_at = $3
			 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
			 RETURNING id, name",
		)
		.bind(&channel_id)
		.bind(organization_id)
		.bind(now)
		.fetch_optional(&mut *tx)
		.await
		.map_err(errors::database)?;
		let Some((id, name)) = deleted else {
			return Err(errors::channel_not_found(&channel_id));
		};
		// Enrollments are soft-deleted; their opt-in/opt-out status is kept.
		sqlx::query(
			"UPDATE channel_subscription SET deleted_at = $3, updated_at = $3
			 WHERE channel_id = $1 AND organization_id = $2 AND deleted_at IS NULL",
		)
		.bind(&id)
		.bind(organization_id)
		.bind(now)
		.execute(&mut *tx)
		.await
		.map_err(errors::database)?;
		tx.commit().await.map_err(errors::database)?;
		Ok(Audited::new(DeleteChannelResponse {
			object: "channel",
			success: true,
			id,
			name,
			event: webhook_events::CHANNEL_DELETE,
		}))
	}
	.await;
	call.respond_audited(audit("deleted"), result)
}
