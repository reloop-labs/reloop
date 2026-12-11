//! `/v1/automations/*`: automations, their enrollments and metrics.
//!
//! Activation and pausing are shared by their own endpoints, create
//! (`status: "active"`) and update (`status`), as in the TS controllers.

pub mod activate;
pub mod create;
pub mod delete;
pub mod enroll;
pub mod enrollment;
pub mod enrollments;
pub mod get;
pub mod list;
pub mod metrics;
pub mod pause;
pub mod update;

use reloop_service::{ApiError, ApiResult};

use super::internal;
use crate::{
	db::{self, Activation},
	engine::{self, resolve_email},
	errors,
	graph::{AutomationGraph, extract_trigger_event, validate_automation_graph},
	models::{AutomationResponse, AutomationRow},
	state::AppState,
	validate,
};

/// `:automation_id`: a live automation of the organization (404 otherwise).
pub async fn require_automation(
	state: &AppState,
	id: &str,
	organization_id: &str,
) -> ApiResult<AutomationRow> {
	validate::path_id("automation_id", id)?;
	db::find_automation(&state.db, id, organization_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::automation_not_found(id))
}

/// Only checks that it exists (list enrollments, get enrollment, metrics).
pub async fn require_automation_exists(
	state: &AppState,
	id: &str,
	organization_id: &str,
) -> ApiResult<()> {
	validate::path_id("automation_id", id)?;
	if db::automation_exists(&state.db, id, organization_id)
		.await
		.map_err(internal)?
	{
		Ok(())
	} else {
		Err(errors::automation_not_found(id))
	}
}

/// `activateAutomationController`: validates the stored graph, checks the
/// trigger's custom event and every send step's From domain, then publishes
/// the graph as the next immutable version and makes it the active one.
pub async fn activate(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	id: &str,
) -> ApiResult<AutomationResponse> {
	let existing = require_automation(state, id, organization_id).await?;
	let graph = AutomationGraph::from_stored(&existing.graph);
	let validation = validate_automation_graph(&graph);
	if !validation.is_valid() {
		return Err(errors::cannot_activate(validation.errors.join(" ")));
	}

	let trigger_event = validation
		.trigger_event
		.clone()
		.or_else(|| extract_trigger_event(&graph).map(str::to_string))
		.or_else(|| existing.trigger_event.clone());
	let Some(trigger_event) = trigger_event else {
		return Err(errors::cannot_activate(
			"Select a custom event as the trigger.",
		));
	};

	// The custom event must still exist for this organization.
	if !db::custom_event_exists(&state.db, organization_id, &trigger_event)
		.await
		.map_err(internal)?
	{
		return Err(errors::cannot_activate(format!(
			"Custom event \"{trigger_event}\" was not found. Create it under Events first."
		)));
	}

	// A From on a domain the organization doesn't have would fail every send.
	let problems = resolve_email::send_step_problems(&state.db, organization_id, &graph)
		.await
		.map_err(internal)?;
	if !problems.is_empty() {
		return Err(errors::cannot_activate(problems.join(" ")));
	}

	// Publishes exactly what was validated: the stored JSON, unchanged.
	let activation = db::activate_automation(
		&state.db,
		id,
		organization_id,
		user_id,
		&existing.graph,
		&trigger_event,
	)
	.await;
	let row = match activation {
		Ok(Activation::Activated(row)) => *row,
		Ok(Activation::NotFound) => return Err(errors::automation_not_found(id)),
		Ok(Activation::GraphChanged) => return Err(errors::activation_conflict(id)),
		// A TS activation took the same version number at the same time.
		Err(error) if db::is_unique_violation(&error) => {
			return Err(errors::activation_conflict(id));
		}
		Err(error) => {
			tracing::error!(automation_id = id, error = %error, "Error activating automation");
			return Err(errors::update_failed(id));
		}
	};

	if let Err(error) = engine::on_activate(state, organization_id, id).await {
		tracing::error!(automation_id = id, error = %format!("{error:#}"), "Activation hook failed");
	}
	Ok(AutomationResponse::new(&row))
}

/// `pauseAutomationController`. Runs in progress stop lazily: their next
/// step cancels them.
pub async fn pause(
	state: &AppState,
	organization_id: &str,
	id: &str,
) -> ApiResult<AutomationResponse> {
	require_automation(state, id, organization_id).await?;
	let row = db::pause_automation(&state.db, id, organization_id)
		.await
		.map_err(|error| {
			tracing::error!(automation_id = id, error = %error, "Error pausing automation");
			errors::update_failed(id)
		})?
		.ok_or_else(|| errors::automation_not_found(id))?;
	if let Err(error) = engine::on_pause(state, organization_id, id).await {
		tracing::error!(automation_id = id, error = %format!("{error:#}"), "Pause hook failed");
	}
	Ok(AutomationResponse::new(&row))
}

/// Unexpected failure while changing an automation, logged.
pub fn failed(
	what: &'static str,
	error: impl std::fmt::Display,
	build: impl FnOnce() -> ApiError,
) -> ApiError {
	tracing::error!(error = %error, "{what}");
	build()
}
