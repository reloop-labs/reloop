//! `POST /v1/labels/threads/{threadId}/assign` (routes/labels/labels.routes.ts).
//!
//! Assignments are IMAP keywords on the conversation's messages in Dovecot
//! (`$Label_<id>`), so mail apps see them as tags too. The route checks the
//! API key scope; the mail store checks the organization.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_mailstore::ids::{parse_message_id, parse_thread_id};
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{db, errors, models::ThreadLabelBody};
use crate::{
	extract::JsonBody,
	mailstore::service::set_thread_label,
	models::SuccessResponse,
	scope::{UNRESTRICTED, assert_label_allowed, assert_thread_allowed, resolve_mailbox_scope},
	state::AppState,
};

/// Assign Label to Thread
///
/// Assign Label to Thread
#[utoipa::path(
	post,
	path = "/v1/labels/threads/{threadId}/assign",
	tag = "Labels",
	operation_id = "postApiInboxV1LabelsThreadsByThreadIdAssign",
	params(
		("threadId" = String, Path),
	),
	request_body = ThreadLabelBody,
	responses(
		(status = 200, description = "Response for status 200", body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn assign_label(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(thread_id): Path<String>,
	JsonBody(body): JsonBody<ThreadLabelBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let organization_id = ctx.organization_id.unwrap_or_default();
	let scope =
		resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref()).await?;
	assert_thread_allowed(&state.db, &scope, &organization_id, &thread_id).await?;
	assert_label_allowed(&state.db, &scope, &organization_id, &body.label_id).await?;

	let Some(label) = db::find_label(&state.db, &body.label_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::label_not_found(&body.label_id));
	};
	let thread_mailbox = parse_thread_id(&thread_id)
		.map(|r| r.mailbox_id)
		.or_else(|| parse_message_id(&thread_id).map(|r| r.mailbox_id));
	if let Some(thread_mailbox) = thread_mailbox
		&& !label.mailbox_id.is_empty()
		&& label.mailbox_id != thread_mailbox
	{
		return Err(errors::label_other_inbox(&body.label_id, &thread_id));
	}
	set_thread_label(
		&state,
		&organization_id,
		&UNRESTRICTED,
		&thread_id,
		&body.label_id,
		true,
	)
	.await?;
	tracing::info!(label_id = %body.label_id, thread_id = %thread_id, "[LABEL] Assigned label to thread");
	// `{ success, threadId, labelId }`; the schema keeps only `success`.
	Ok(Json(SuccessResponse::ok()))
}
