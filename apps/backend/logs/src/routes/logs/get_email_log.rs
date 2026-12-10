//! `GET /v1/emails/{id}`: one email with its events and where it came from.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use sqlx::PgPool;

use crate::{
	app::AppState,
	db, errors,
	models::{EmailLogFullEntry, EmailLogRawEntry},
	scope::{self, EmailScope},
	send_origin, validate,
};

/// Get Email Log Details
///
/// Returns detailed information for a specific email log.
#[utoipa::path(
	get,
	path = "/v1/emails/{id}",
	tag = "Logs",
	operation_id = "getApiLogsV1EmailsById",
	params(("id" = String, Path)),
	responses(
		(status = 200, body = EmailLogFullEntry),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_email_log(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Json<EmailLogFullEntry>> {
	validate::path_id("id", &id)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope = scope::email_scope(&state.db, &ctx).await?;
	let email = load(&state.db, organization_id, &scope, &id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::email_log_not_found(&id))?;
	Ok(Json(email.into()))
}

/// The organization's email `id` with its events (oldest first), source and
/// origin; `None` when it has no such email or `scope` does not allow it.
pub async fn load(
	db: &PgPool,
	organization_id: &str,
	scope: &EmailScope,
	id: &str,
) -> sqlx::Result<Option<EmailLogRawEntry>> {
	let Some(row) = db::find_email_log(db, organization_id, scope, id).await? else {
		return Ok(None);
	};
	let (events, send) = tokio::try_join!(
		db::email_events(db, organization_id, &row.id),
		send_origin::resolve_email_send(db, organization_id, &row.id, Some(&row.source), &row.tags),
	)?;
	Ok(Some(EmailLogRawEntry::new(
		row,
		events,
		send.source,
		send.origin,
	)))
}
