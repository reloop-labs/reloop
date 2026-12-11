//! `PATCH /v1/automations/{automation_id}`: name, description, re-entry,
//! the flow (`steps` + `connections`, or the dashboard's raw `graph`) and
//! `status`.

use axum::{
	body::Bytes,
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::ApiResult;

use super::{activate, failed, pause, require_automation};
use crate::{
	access::FullAccess,
	audit::{self, RequestInfo},
	db::{self, AutomationPatch},
	errors,
	graph::{
		AutomationGraph, extract_trigger_event, graph_structure_problems, steps::steps_to_graph,
		validate_automation_graph,
	},
	js,
	models::{AutomationResponse, Patch, UpdateAutomationBody, UpdateStatus},
	routes::Call,
	state::AppState,
	validate,
};

/// Update automation
///
/// Updates automation name, description, re-entry, or draft graph
#[utoipa::path(
	patch,
	path = "/v1/automations/{automation_id}",
	tag = "Automations",
	operation_id = "patchApiWorkflowV1AutomationsByAutomation_id",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	request_body = UpdateAutomationBody,
	responses(
		(status = 200, body = AutomationResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_automation(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		validate::path_id("automation_id", &automation_id)?;
		let body = call.json_body(&body)?;
		let input = validate::update_automation(body.as_ref())?;
		update(&state, &access, &automation_id, input).await
	}
	.await;
	call.respond_audited(&audit::AUTOMATION, "updated", StatusCode::OK, result)
}

/// The graph a PATCH stores, if it changes the flow; checked for shape
/// before anything is loaded (a looping graph is a 400 even on a draft).
pub fn graph_input(body: &UpdateAutomationBody) -> ApiResult<Option<AutomationGraph>> {
	if body.steps.is_some() && body.graph.is_some() {
		return Err(errors::invalid_graph(&[
			"Send either `steps` + `connections` or `graph`, not both.".into(),
		]));
	}
	if body.connections.is_some() && body.steps.is_none() {
		return Err(errors::invalid_graph(&[
			"Send `steps` together with `connections` (they replace the whole flow).".into(),
		]));
	}
	let graph = match &body.steps {
		Some(steps) => Some(
			steps_to_graph(steps, body.connections.as_deref().unwrap_or_default())
				.map_err(|problems| errors::invalid_graph(&problems))?,
		),
		None => body.graph.clone(),
	};
	if let Some(graph) = &graph {
		// A raw `graph` gets the same loop/shape rules as `steps`, even on a
		// draft: activation snapshots whatever is stored here.
		let problems = graph_structure_problems(graph);
		if !problems.is_empty() {
			return Err(errors::invalid_graph(&problems));
		}
	}
	Ok(graph)
}

async fn update(
	state: &AppState,
	access: &FullAccess,
	id: &str,
	body: UpdateAutomationBody,
) -> ApiResult<AutomationResponse> {
	let organization_id = access.organization_id();
	let graph = graph_input(&body)?;
	let existing = require_automation(state, id, organization_id).await?;

	let graph_value = graph.as_ref().map(AutomationGraph::to_value);
	let mut patch = AutomationPatch {
		name: body.name.as_deref().map(js::js_trim),
		description: match &body.description {
			Patch::Absent => None,
			Patch::Null => Some(None),
			Patch::Value(text) => Some(Some(js::js_trim(text)).filter(|d| !d.is_empty())),
		},
		reentry: body.reentry.map(|r| r.as_str()),
		graph: graph_value.as_ref(),
		trigger_event: None,
	};
	if let Some(graph) = &graph {
		// Shape was checked above; the rest (trigger, templates, ...) only
		// has to be complete on activate, so drafts can be saved half-done.
		patch.trigger_event = extract_trigger_event(graph);
		// An active automation's graph must stay activatable.
		if existing.status == "active" {
			let validation = validate_automation_graph(graph);
			if !validation.is_valid() {
				return Err(errors::invalid_graph(&validation.errors));
			}
		}
	}

	let row = db::update_automation(&state.db, id, organization_id, &patch)
		.await
		.map_err(|e| failed("Error updating automation", e, || errors::update_failed(id)))?
		.ok_or_else(|| errors::automation_not_found(id))?;

	match body.status {
		Some(UpdateStatus::Active) => activate(state, organization_id, &access.0.user_id, id).await,
		Some(UpdateStatus::Paused) if row.status != "paused" => {
			pause(state, organization_id, id).await
		}
		_ => Ok(AutomationResponse::new(&row)),
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// The TS controller test: a looping raw graph is refused before any
	/// lookup, so no database row is needed.
	#[test]
	fn refuses_a_looping_graph_even_for_a_draft() {
		let body = validate::update_automation(Some(&json!({
			"graph": {
				"nodes": [
					{"id": "trigger", "type": "trigger", "position": {"x": 0, "y": 0}, "data": {"eventKey": "trigger.signup"}},
					{"id": "send", "type": "send_email", "position": {"x": 0, "y": 0}, "data": {"templateId": "tpl_1"}},
					{"id": "wait", "type": "delay", "position": {"x": 0, "y": 0}, "data": {"amount": 0, "unit": "minutes"}}
				],
				"edges": [
					{"id": "e1", "source": "trigger", "target": "send"},
					{"id": "e2", "source": "send", "target": "wait"},
					{"id": "e3", "source": "wait", "target": "send"}
				]
			}
		})))
		.unwrap();
		let error = graph_input(&body).unwrap_err();
		assert_eq!(error.status.as_u16(), 400);
		assert!(error.body.why.unwrap().contains("loop back"));
	}

	#[test]
	fn refuses_steps_with_graph_and_connections_without_steps() {
		let both = validate::update_automation(Some(&json!({
			"steps": [], "graph": {"nodes": [], "edges": []}
		})))
		.unwrap();
		assert!(
			graph_input(&both)
				.unwrap_err()
				.body
				.why
				.unwrap()
				.contains("not both")
		);
		let lone = validate::update_automation(Some(&json!({"connections": []}))).unwrap();
		assert!(graph_input(&lone).is_err());
		let none = validate::update_automation(Some(&json!({"name": "x"}))).unwrap();
		assert!(graph_input(&none).unwrap().is_none());
	}
}
