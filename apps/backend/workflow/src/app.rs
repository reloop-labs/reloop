//! The route table and the OpenAPI document. `AppState` is in `state.rs`.

use std::sync::LazyLock;

use axum::{
	Router,
	routing::{get, post},
};
use reloop_service::openapi::ApiKeySecurity;
use serde_json::Value;
use utoipa::OpenApi;

pub use crate::config::PREFIX;
use crate::{
	graph::{
		AutomationGraph, GraphEdge, GraphNode, Position,
		steps::{AutomationConnection, AutomationStep, ConnectionInput, ConnectionType, StepInput},
	},
	models::{
		AutomationListResponse, AutomationResponse, AutomationStatusDoc, CreateAutomationBody,
		CreateEventBody, CreateStatus, DailyMetrics, DeleteResponse, EmailCounts, EnrollBody,
		EnrollResponse, EnrollmentDetailResponse, EnrollmentListResponse, EnrollmentResponse,
		EnrollmentStatusDoc, EnrollmentTrigger, EventListResponse, EventResponse, MetricsResponse,
		PropertyInput, PropertyResponse, PropertyTypeName, Reentry, RunCounts, RunMetrics,
		StepEmailResponse, StepMetrics, StepRunResponse, StepRunStatusDoc, TrackBody,
		TrackResponse, UpdateAutomationBody, UpdateEventBody, UpdateStatus,
	},
	routes,
	state::AppState,
};

#[derive(OpenApi)]
#[openapi(
	info(title = "Workflow Service"),
	paths(
		routes::automation::create::create_automation,
		routes::automation::list::list_automations,
		routes::automation::activate::activate_automation,
		routes::automation::pause::pause_automation,
		routes::automation::enroll::enroll_contact,
		routes::automation::enrollments::list_enrollments,
		routes::automation::enrollment::get_enrollment,
		routes::automation::metrics::get_metrics,
		routes::automation::get::get_automation,
		routes::automation::update::update_automation,
		routes::automation::delete::delete_automation,
		routes::event::create::create_event,
		routes::event::list::list_events,
		routes::event::track::track_event,
		routes::event::get::get_event,
		routes::event::update::update_event,
		routes::event::delete::delete_event,
	),
	components(schemas(
		AutomationGraph,
		GraphNode,
		GraphEdge,
		Position,
		StepInput,
		ConnectionInput,
		AutomationStep,
		AutomationConnection,
		ConnectionType,
		AutomationStatusDoc,
		EnrollmentStatusDoc,
		StepRunStatusDoc,
		Reentry,
		CreateStatus,
		UpdateStatus,
		CreateAutomationBody,
		UpdateAutomationBody,
		AutomationResponse,
		AutomationListResponse,
		DeleteResponse,
		EnrollBody,
		EnrollResponse,
		EnrollmentResponse,
		EnrollmentListResponse,
		EnrollmentDetailResponse,
		EnrollmentTrigger,
		StepRunResponse,
		StepEmailResponse,
		MetricsResponse,
		RunMetrics,
		RunCounts,
		EmailCounts,
		StepMetrics,
		DailyMetrics,
		PropertyTypeName,
		PropertyInput,
		PropertyResponse,
		CreateEventBody,
		UpdateEventBody,
		EventResponse,
		EventListResponse,
		TrackBody,
		TrackResponse,
	)),
	modifiers(&ApiKeySecurity),
	tags((name = "Automations"), (name = "Events"))
)]
struct ApiDoc;

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// by `scripts/export-assets.ts`.
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The operationId Elysia generated: method, then each path segment with its
/// first letter upper-cased, `{param}` as `By<Param>`
/// (`/api/workflow/v1/automations/{automation_id}` →
/// `getApiWorkflowV1AutomationsByAutomation_id`). The docs site names its
/// API pages after these, so they must not change.
pub fn elysia_operation_id(method: &str, path: &str) -> String {
	let mut id = method.to_ascii_lowercase();
	for segment in path.split('/').filter(|s| !s.is_empty()) {
		let (prefix, name) = match segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
			Some(param) => ("By", param),
			None => ("", segment),
		};
		id.push_str(prefix);
		let mut chars = name.chars();
		if let Some(first) = chars.next() {
			id.extend(first.to_uppercase());
			id.push_str(chars.as_str());
		}
	}
	id
}

/// The OpenAPI document, with paths under [`PREFIX`], Elysia operationIds
/// and code samples.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			let full = format!("{PREFIX}{path}");
			for (method, operation) in [
				("get", &mut item.get),
				("post", &mut item.post),
				("patch", &mut item.patch),
				("delete", &mut item.delete),
				("put", &mut item.put),
			] {
				let Some(operation) = operation else { continue };
				let id = operation
					.operation_id
					.get_or_insert_with(|| elysia_operation_id(method, full.trim_end_matches('/')));
				if let Some(samples) = CODE_SAMPLES.get(id.as_str()) {
					operation
						.extensions
						.get_or_insert_with(Default::default)
						.insert("x-codeSamples".to_string(), samples.clone());
				}
			}
			(full, item)
		})
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`]. Trailing slashes are trimmed before
/// routing (`reloop_service::server`), so `/v1/automations/` is served by
/// `/v1/automations`. The BullMQ Workbench UI (`/jobs`) is gone.
pub fn router() -> Router<AppState> {
	use routes::{automation as a, event as e, landing};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route(
			"/v1/automations",
			post(a::create::create_automation).get(a::list::list_automations),
		)
		.route(
			"/v1/automations/{automation_id}",
			get(a::get::get_automation)
				.patch(a::update::update_automation)
				.delete(a::delete::delete_automation),
		)
		.route(
			"/v1/automations/{automation_id}/activate",
			post(a::activate::activate_automation),
		)
		.route(
			"/v1/automations/{automation_id}/pause",
			post(a::pause::pause_automation),
		)
		.route(
			"/v1/automations/{automation_id}/enroll",
			post(a::enroll::enroll_contact),
		)
		.route(
			"/v1/automations/{automation_id}/enrollments",
			get(a::enrollments::list_enrollments),
		)
		.route(
			"/v1/automations/{automation_id}/enrollments/{enrollment_id}",
			get(a::enrollment::get_enrollment),
		)
		.route(
			"/v1/automations/{automation_id}/metrics",
			get(a::metrics::get_metrics),
		)
		.route(
			"/v1/events",
			post(e::create::create_event).get(e::list::list_events),
		)
		.route("/v1/events/track", post(e::track::track_event))
		.route(
			"/v1/events/{event_id}",
			get(e::get::get_event)
				.patch(e::update::update_event)
				.delete(e::delete::delete_event),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn operation_ids_match_the_typescript_service() {
		let spec = serde_json::to_value(openapi()).unwrap();
		let mut ids: Vec<(String, String, String)> = Vec::new();
		for (path, item) in spec["paths"].as_object().unwrap() {
			for (method, op) in item.as_object().unwrap() {
				ids.push((
					method.clone(),
					path.clone(),
					op["operationId"].as_str().unwrap().to_string(),
				));
			}
		}
		let a = "/api/workflow/v1/automations";
		let e = "/api/workflow/v1/events";
		let expected = [
			("post", format!("{a}/"), "postApiWorkflowV1Automations"),
			("get", format!("{a}/"), "getApiWorkflowV1Automations"),
			(
				"get",
				format!("{a}/{{automation_id}}"),
				"getApiWorkflowV1AutomationsByAutomation_id",
			),
			(
				"patch",
				format!("{a}/{{automation_id}}"),
				"patchApiWorkflowV1AutomationsByAutomation_id",
			),
			(
				"delete",
				format!("{a}/{{automation_id}}"),
				"deleteApiWorkflowV1AutomationsByAutomation_id",
			),
			(
				"post",
				format!("{a}/{{automation_id}}/activate"),
				"postApiWorkflowV1AutomationsByAutomation_idActivate",
			),
			(
				"post",
				format!("{a}/{{automation_id}}/pause"),
				"postApiWorkflowV1AutomationsByAutomation_idPause",
			),
			(
				"post",
				format!("{a}/{{automation_id}}/enroll"),
				"postApiWorkflowV1AutomationsByAutomation_idEnroll",
			),
			(
				"get",
				format!("{a}/{{automation_id}}/enrollments"),
				"getApiWorkflowV1AutomationsByAutomation_idEnrollments",
			),
			(
				"get",
				format!("{a}/{{automation_id}}/enrollments/{{enrollment_id}}"),
				"getApiWorkflowV1AutomationsByAutomation_idEnrollmentsByEnrollment_id",
			),
			(
				"get",
				format!("{a}/{{automation_id}}/metrics"),
				"getApiWorkflowV1AutomationsByAutomation_idMetrics",
			),
			("post", format!("{e}/"), "postApiWorkflowV1Events"),
			("get", format!("{e}/"), "getApiWorkflowV1Events"),
			("post", format!("{e}/track"), "postApiWorkflowV1EventsTrack"),
			(
				"get",
				format!("{e}/{{event_id}}"),
				"getApiWorkflowV1EventsByEvent_id",
			),
			(
				"patch",
				format!("{e}/{{event_id}}"),
				"patchApiWorkflowV1EventsByEvent_id",
			),
			(
				"delete",
				format!("{e}/{{event_id}}"),
				"deleteApiWorkflowV1EventsByEvent_id",
			),
		];
		for (method, path, id) in &expected {
			assert!(
				ids.contains(&(method.to_string(), path.clone(), id.to_string())),
				"missing {method} {path} {id}: {ids:?}"
			);
			// Explicit ids follow the same rule as generated ones.
			assert_eq!(elysia_operation_id(method, path.trim_end_matches('/')), *id);
		}
		assert_eq!(ids.len(), expected.len());
		// Every documented operation has a summary and a description (AGENTS.md).
		for item in spec["paths"].as_object().unwrap().values() {
			for op in item.as_object().unwrap().values() {
				assert!(op["summary"].is_string(), "{op}");
				assert!(op["description"].is_string(), "{op}");
			}
		}
		// Every code sample lands on an operation (metrics has none in TS).
		let with_samples = spec["paths"]
			.as_object()
			.unwrap()
			.values()
			.flat_map(|item| item.as_object().unwrap().values())
			.filter(|op| op["x-codeSamples"].is_array())
			.count();
		assert_eq!(with_samples, CODE_SAMPLES.len());
		assert_eq!(with_samples, expected.len() - 1);
	}
}
