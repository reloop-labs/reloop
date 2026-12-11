//! `POST /v1/automations`: a draft, or an active automation with
//! `status: "active"`.

use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use reloop_service::ApiResult;
use serde_json::Value;

use super::{activate, failed};
use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	db::{self, NewAutomation},
	errors,
	graph::{empty_graph, extract_trigger_event, graph_structure_problems, steps::steps_to_graph},
	js,
	models::{AutomationResponse, CreateAutomationBody, CreateStatus, Reentry},
	routes::Call,
	state::AppState,
	validate,
};

/// Create automation
///
/// Creates an automation from `steps` and the `connections` between them. It starts as a draft unless `status` is "active", which validates it and starts it right away.
#[utoipa::path(
	post,
	path = "/v1/automations/",
	tag = "Automations",
	operation_id = "postApiWorkflowV1Automations",
	request_body = CreateAutomationBody,
	responses(
		(status = 201, body = AutomationResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::create_automation(body.as_ref())?;
		create(&state, &access, input).await
	}
	.await;
	call.respond_audited(&audit::AUTOMATION, "created", StatusCode::CREATED, result)
}

async fn create(
	state: &AppState,
	access: &FullAccess,
	body: CreateAutomationBody,
) -> ApiResult<AutomationResponse> {
	let organization_id = access.organization_id();
	if body.connections.is_some() && body.steps.is_none() {
		return Err(errors::invalid_graph(&[
			"Send `steps` together with `connections`.".into(),
		]));
	}
	let graph = match &body.steps {
		Some(steps) => steps_to_graph(steps, body.connections.as_deref().unwrap_or_default())
			.map_err(|problems| errors::invalid_graph(&problems))?,
		None => empty_graph(),
	};
	// Same rules as update and activate (size caps on top of steps_to_graph's).
	let problems = graph_structure_problems(&graph);
	if !problems.is_empty() {
		return Err(errors::invalid_graph(&problems));
	}

	let graph_value: Value = graph.to_value();
	let description = body
		.description
		.as_deref()
		.map(js::js_trim)
		.filter(|d| !d.is_empty());
	let row = db::insert_automation(
		&state.db,
		NewAutomation {
			organization_id,
			user_id: &access.0.user_id,
			name: js::js_trim(&body.name),
			description,
			graph: &graph_value,
			trigger_event: extract_trigger_event(&graph),
			reentry: body.reentry.unwrap_or(Reentry::Once).as_str(),
		},
	)
	.await
	.map_err(|e| failed("Error creating automation", e, errors::create_failed))?;

	if body.status != Some(CreateStatus::Active) {
		return Ok(AutomationResponse::new(&row));
	}
	match activate(state, organization_id, &access.0.user_id, &row.id).await {
		Ok(active) => Ok(active),
		Err(error) => {
			// Starting failed (e.g. unknown event): don't leave a half-made draft.
			if let Err(e) = db::discard_automation(&state.db, &row.id, organization_id).await {
				tracing::error!(automation_id = %row.id, error = %e, "Could not discard automation");
			}
			Err(error)
		}
	}
}
