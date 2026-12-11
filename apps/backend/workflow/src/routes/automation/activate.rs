//! `POST /v1/automations/{automation_id}/activate`.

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

/// Activate automation
///
/// Publishes an immutable version snapshot and starts enrolling contacts on the trigger
#[utoipa::path(
	post,
	path = "/v1/automations/{automation_id}/activate",
	tag = "Automations",
	operation_id = "postApiWorkflowV1AutomationsByAutomation_idActivate",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	responses(
		(status = 200, body = AutomationResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn activate_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = super::activate(
		&state,
		access.organization_id(),
		&access.0.user_id,
		&automation_id,
	)
	.await;
	call.respond_audited(&audit::AUTOMATION, "activated", StatusCode::OK, result)
}
