//! `GET /v1/labels/` (routes/labels/labels.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db,
	models::{LabelItem, ListLabelsQuery},
};
use crate::{
	extract::QueryParams,
	scope::{assert_mailbox_allowed, resolve_mailbox_scope, scope_allows_mailbox},
	state::AppState,
};

/// List Labels
///
/// List email labels for the organization or mailbox
#[utoipa::path(
	get,
	path = "/v1/labels/",
	tag = "Labels",
	operation_id = "getApiInboxV1Labels",
	params(ListLabelsQuery),
	responses(
		(status = 200, description = "Response for status 200", body = Vec<LabelItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_labels(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	QueryParams(query): QueryParams<ListLabelsQuery>,
) -> ApiResult<Json<Vec<LabelItem>>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	// `if (query.mailboxId)`: an empty id counts as absent.
	let mailbox_id = query.mailbox_id.as_deref().filter(|id| !id.is_empty());
	if let Some(mailbox_id) = mailbox_id {
		assert_mailbox_allowed(&scope, Some(mailbox_id))?;
	}
	let labels = db::list_labels(&state.db, &organization_id, mailbox_id)
		.await
		.map_err(ApiError::internal)?;
	Ok(Json(
		labels
			.into_iter()
			.filter(|l| scope_allows_mailbox(&scope, Some(&l.mailbox_id)))
			.map(Into::into)
			.collect(),
	))
}
