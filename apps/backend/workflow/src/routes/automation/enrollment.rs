//! `GET /v1/automations/{automation_id}/enrollments/{enrollment_id}`: one run,
//! its step runs, the version it follows and, per send step, the email it
//! sent or will send.

use std::collections::HashMap;

use axum::{
	extract::{Path, State},
	response::Response,
};
use futures_util::{StreamExt, TryStreamExt, stream};
use reloop_service::ApiResult;
use serde_json::{Map, Value};

use super::require_automation_exists;
use crate::{
	access::FullAccess,
	audit::RequestInfo,
	db::{self, SentEmail},
	engine::resolve_email::{self, SendEmailNodeData, StepContact},
	errors,
	graph::AutomationGraph,
	js,
	models::{
		EnrollmentDetailResponse, EnrollmentResponse, EnrollmentRow, EnrollmentTrigger,
		StepEmailResponse, StepRunResponse, StepRunRow,
	},
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Send steps resolved at once (each is a template lookup and a domain check).
const RESOLVE_CONCURRENCY: usize = 4;

/// Get enrollment
///
/// Retrieves an enrollment and its step runs
#[utoipa::path(
	get,
	path = "/v1/automations/{automation_id}/enrollments/{enrollment_id}",
	tag = "Automations",
	operation_id = "getApiWorkflowV1AutomationsByAutomation_idEnrollmentsByEnrollment_id",
	params(
		("automation_id" = String, Path, description = "Automation ID (auto_...)"),
		("enrollment_id" = String, Path, description = "Enrollment ID (enr_...)"),
	),
	responses(
		(status = 200, body = EnrollmentDetailResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_enrollment(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path((automation_id, enrollment_id)): Path<(String, String)>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = get(
		&state,
		access.organization_id(),
		&automation_id,
		&enrollment_id,
	)
	.await;
	call.respond(result)
}

async fn get(
	state: &AppState,
	organization_id: &str,
	automation_id: &str,
	enrollment_id: &str,
) -> ApiResult<EnrollmentDetailResponse> {
	validate::path_id("enrollment_id", enrollment_id)?;
	require_automation_exists(state, automation_id, organization_id).await?;
	let enrollment = db::find_enrollment(&state.db, enrollment_id, automation_id, organization_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::enrollment_not_found(enrollment_id))?;

	let (steps, graph) = tokio::try_join!(
		db::step_runs(&state.db, &enrollment.id, organization_id),
		db::version_graph(&state.db, &enrollment.version_id, automation_id),
	)
	.map_err(internal)?;
	let graph = graph
		.map(|g| AutomationGraph::from_stored(&g))
		.unwrap_or_default();
	let emails = step_emails(state, organization_id, &graph, &steps, &enrollment).await?;

	let context = enrollment.context.as_object();
	Ok(EnrollmentDetailResponse {
		enrollment: EnrollmentResponse::new(&enrollment),
		trigger: EnrollmentTrigger {
			event_key: context
				.and_then(|c| c.get("eventKey"))
				.and_then(Value::as_str)
				.map(str::to_string),
			properties: context
				.and_then(|c| c.get("properties"))
				.filter(|p| !p.is_null())
				.cloned()
				.unwrap_or_else(|| Value::Object(Map::new())),
		},
		graph,
		emails,
		steps: steps.iter().map(StepRunResponse::new).collect(),
	})
}

/// The email each send step sends this contact: what went out once it has,
/// otherwise what it will send as configured (with any problem that stops it).
async fn step_emails(
	state: &AppState,
	organization_id: &str,
	graph: &AutomationGraph,
	steps: &[StepRunRow],
	enrollment: &EnrollmentRow,
) -> ApiResult<Map<String, Value>> {
	// The latest run of each node (steps are oldest first).
	let latest: HashMap<&str, Option<&str>> = steps
		.iter()
		.map(|s| (s.node_id.as_str(), s.email_log_id.as_deref()))
		.collect();
	let send_nodes: Vec<_> = graph.nodes.iter().filter(|n| n.is("send_email")).collect();
	let email_ids: Vec<String> = send_nodes
		.iter()
		.filter_map(|n| latest.get(n.id.as_str()).copied().flatten())
		.map(str::to_string)
		.collect();
	// One query for every sent email, filtered to the organization.
	let sent: HashMap<String, SentEmail> = db::sent_emails(&state.db, &email_ids, organization_id)
		.await
		.map_err(internal)?
		.into_iter()
		.map(|row| (row.id.clone(), row))
		.collect();
	let contact = StepContact {
		email: enrollment.contact_email.clone().unwrap_or_default(),
		first_name: enrollment.contact_first_name.clone(),
		last_name: enrollment.contact_last_name.clone(),
	};

	let items: Vec<(String, SendEmailNodeData, Option<SentEmail>)> = send_nodes
		.iter()
		.map(|node| {
			let email_id = latest.get(node.id.as_str()).copied().flatten();
			let log = email_id.and_then(|id| sent.get(id)).cloned();
			(
				node.id.clone(),
				SendEmailNodeData::from_data(&node.data),
				log,
			)
		})
		.collect();
	let contact = &contact;
	let resolved: Vec<(String, StepEmailResponse)> = stream::iter(items)
		.map(|(id, data, log)| async move {
			let email = step_email(state, organization_id, contact, &data, log).await?;
			sqlx::Result::Ok((id, email))
		})
		.buffered(RESOLVE_CONCURRENCY)
		.try_collect::<Vec<_>>()
		.await
		.map_err(|e: sqlx::Error| internal(e))?;

	let mut emails = Map::new();
	for (id, email) in resolved {
		emails.insert(id, serde_json::to_value(email).unwrap_or(Value::Null));
	}
	Ok(emails)
}

/// One send step's email: what went out (`log`), or what it will send.
async fn step_email(
	state: &AppState,
	organization_id: &str,
	contact: &StepContact,
	data: &SendEmailNodeData,
	log: Option<SentEmail>,
) -> sqlx::Result<StepEmailResponse> {
	let resolved =
		resolve_email::resolve_step_email(&state.db, organization_id, data, contact).await?;
	Ok(match log {
		Some(log) => StepEmailResponse {
			from: Some(match &log.from_name {
				Some(name) if !name.is_empty() => format!("{name} <{}>", log.from_email),
				_ => log.from_email.clone(),
			}),
			to: to_list(&log.to_emails),
			subject: log.subject,
			// The mail log keeps the request's HTML, not the template it
			// rendered, so a template step shows the template.
			html: if resolved.template_id.is_some() {
				resolved.html.or(log.html_body)
			} else {
				log.html_body
			},
			template_id: resolved.template_id,
			template_name: resolved.template_name,
			sent: true,
			email_id: Some(log.id),
			delivery_status: Some(log.status),
			problem: None,
		},
		None => {
			let problem = resolve_email::from_address_problem(
				&state.db,
				organization_id,
				resolved.from.as_deref(),
			)
			.await?;
			StepEmailResponse {
				from: resolved.from,
				to: resolved.to,
				subject: resolved.subject,
				template_id: resolved.template_id,
				template_name: resolved.template_name,
				html: resolved.html,
				sent: false,
				email_id: None,
				delivery_status: None,
				problem,
			}
		}
	})
}

/// `toEmails.join(", ")` of the JSON array column.
fn to_list(value: &Value) -> String {
	match value {
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => js::string(other),
			})
			.collect::<Vec<_>>()
			.join(", "),
		Value::Null => String::new(),
		other => js::string(other),
	}
}
