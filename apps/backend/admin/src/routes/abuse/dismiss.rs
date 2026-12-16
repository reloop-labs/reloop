//! `POST /v1/abuse/events/{eventId}/dismiss`.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};

use super::{
	check_length, errors,
	models::DismissBody,
	service::{self, DismissOutcome, now_utc},
};
use crate::{extract::JsonBody, models::SuccessResponse, state::AppState};

/// Dismiss an abuse event as a false positive
///
/// Marks one open event dismissed, with an optional internal `note`, so it
/// no longer counts toward automatic restriction or the open queue. The
/// change and its `abuse_event.dismissed` audit row commit together.
/// Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/abuse/events/{eventId}/dismiss",
	tag = "Admin",
	operation_id = "postApiAdminV1AbuseEventsByEventIdDismiss",
	params(("eventId" = String, Path)),
	request_body = DismissBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn dismiss_event(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(event_id): Path<String>,
	JsonBody(body): JsonBody<DismissBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let note = body
		.note
		.as_deref()
		.map(str::trim)
		.filter(|n| !n.is_empty());
	if let Some(note) = note {
		let mut problems = Vec::new();
		check_length(&mut problems, "/note", note, 1, 500);
		if !problems.is_empty() {
			return Err(ApiError::validation("request body", problems));
		}
	}
	match service::dismiss(&state.db, &event_id, &ctx.user_id, note, now_utc())
		.await
		.map_err(ApiError::internal)?
	{
		DismissOutcome::Dismissed => Ok(Json(SuccessResponse::OK)),
		DismissOutcome::NotFound => Err(errors::event_not_found(&event_id)),
		DismissOutcome::NotOpen(status) => Err(errors::event_not_open(&event_id, &status)),
	}
}
