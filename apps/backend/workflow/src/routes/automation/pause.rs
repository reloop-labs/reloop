//! `POST /v1/automations/{automation_id}/pause`.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};

use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	models::AutomationResponse,
	routes::Call,
	state::AppState,
};

/// Pause automation
///
/// Stops new enrollments for this automation
#[utoipa::path(
	post,
	path = "/v1/automations/{automation_id}/pause",
	tag = "Automations",
	operation_id = "postApiWorkflowV1AutomationsByAutomation_idPause",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	responses(
		(status = 200, body = AutomationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn pause_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = super::pause(&state, access.organization_id(), &automation_id).await;
	call.respond_audited(&audit::AUTOMATION, "paused", StatusCode::OK, result)
}
