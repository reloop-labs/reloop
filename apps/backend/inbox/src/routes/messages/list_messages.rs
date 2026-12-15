//! `GET /v1/messages/` (routes/messages/list-messages).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{models::ListMessagesQueryRaw, organization_id};
use crate::{
	extract::QueryParams,
	mailstore::{
		serialize::MessageItem,
		service::{self, ListMessagesOptions},
	},
	scope::{list_mailbox_filter, resolve_mailbox_scope},
	state::AppState,
};

/// List Messages
///
/// Retrieve inbox emails for the active organization
#[utoipa::path(
	get,
	path = "/v1/messages/",
	tag = "Messages",
	operation_id = "getApiInboxV1Messages",
	params(
		("mailboxId" = Option<String>, Query, description = "Filter messages by mailbox ID"),
		("limit" = Option<f64>, Query, maximum = 200),
		("offset" = Option<f64>, Query),
		("q" = Option<String>, Query, description = "Search subject, snippet, sender"),
		("isSpam" = Option<bool>, Query, description = "Filter by spam status"),
	),
	responses(
		(status = 200, description = "Response for status 200", body = Vec<MessageItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_messages(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	QueryParams(query): QueryParams<ListMessagesQueryRaw>,
) -> ApiResult<Json<Vec<MessageItem>>> {
	let query = query.parse()?;
	let organization_id = organization_id(&ctx);
	let scope =
		resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	let mailbox_ids = list_mailbox_filter(&scope, query.mailbox_id.as_deref())?;
	// getMessagesController: `mailboxIds ?? (mailboxId ? [mailboxId] : undefined)`.
	let mailbox_ids = mailbox_ids.or_else(|| {
		query
			.mailbox_id
			.clone()
			.filter(|id| !id.is_empty())
			.map(|id| vec![id])
	});
	let options = ListMessagesOptions {
		q: query.q,
		is_spam: query.is_spam,
		start: query.start,
		end: query.end,
	};
	let messages =
		service::list_messages(&state, organization_id, mailbox_ids.as_deref(), &options).await?;
	Ok(Json(messages))
}
