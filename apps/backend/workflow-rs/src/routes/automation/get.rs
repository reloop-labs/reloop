//! `GET /v1/automations/{automation_id}`.

use axum::{
	extract::{Path, State},
	response::Response,
};

use super::require_automation;
use crate::{
	access::FullAccess, audit::RequestInfo, models::AutomationResponse, routes::Call,
	state::AppState,
};

/// Get automation
///
/// Retrieves an automation workflow by ID
#[utoipa::path(
	get,
	path = "/v1/automations/{automation_id}",
	tag = "Automations",
	operation_id = "getApiWorkflowV1AutomationsByAutomation_id",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	responses(
		(status = 200, body = AutomationResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = require_automation(&state, &automation_id, access.organization_id())
		.await
		.map(|row| AutomationResponse::new(&row));
	call.respond(result)
}
