//! `POST /v1/ai/update-subject` (routes/ai/ai.routes.ts).

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use super::{
	controllers,
	models::{SubjectBody, SubjectResponse},
};
use crate::{extract::JsonBody, state::AppState};

/// Update Subject From Body
///
/// Update and generate a subject line based on the email body
#[utoipa::path(
	post,
	path = "/v1/ai/update-subject",
	tag = "AI",
	operation_id = "postApiInboxV1AiUpdate-subject",
	request_body = SubjectBody,
	responses(
		(status = 200, body = SubjectResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_subject(
	Auth(_ctx): Auth,
	State(state): State<AppState>,
	JsonBody(body): JsonBody<SubjectBody>,
) -> ApiResult<Json<SubjectResponse>> {
	controllers::generate_subject(&state, &body).await.map(Json)
}
