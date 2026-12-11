//! Starting and stopping runs (`handlers/automation/enroll.ts`).

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::{
	executor::Deps,
	queue::EnqueueStep,
	store::{self, now},
};
use crate::graph::{self, AutomationGraph};

/// The automation fields enrolling needs, from whatever row the caller has.
#[derive(Debug, Clone, Copy)]
pub struct AutomationRef<'a> {
	pub id: &'a str,
	pub organization_id: &'a str,
	pub active_version_id: Option<&'a str>,
	/// `once` | `restart` | `parallel`.
	pub reentry: &'a str,
}

/// What the trigger carried, stored on the run (`context`) for conditions.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrollContext {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event_key: Option<String>,
	pub properties: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
	MissingVersion,
	AlreadyEnrolled,
	NoSteps,
	MissingNode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnrollOutcome {
	Enrolled {
		enrollment_id: String,
		step_run_id: String,
		/// How long the first step waits (a leading delay step), in ms.
		delay_ms: i64,
	},
	Skipped {
		reason: SkipReason,
		existing_enrollment_id: Option<String>,
	},
}

#[derive(Debug, thiserror::Error)]
pub enum EnrollError {
	/// The first step is a delay that is malformed or over the 365-day cap.
	/// Nothing was written, so a `once` contact isn't locked out.
	#[error("{0}")]
	InvalidDelay(String),
	#[error("database: {0}")]
	Db(#[from] sqlx::Error),
}

fn skipped(reason: SkipReason, existing: Option<String>) -> EnrollOutcome {
	EnrollOutcome::Skipped {
		reason,
		existing_enrollment_id: existing,
	}
}

/// `enrollContactInAutomation`.
pub async fn enroll_contact(
	db: &PgPool,
	deps: &Deps,
	automation: AutomationRef<'_>,
	contact_id: &str,
	context: Option<EnrollContext>,
) -> Result<EnrollOutcome, EnrollError> {
	let Some(version_id) = automation.active_version_id.filter(|v| !v.is_empty()) else {
		tracing::warn!(
			automation_id = automation.id,
			"active automation has no version; skipped"
		);
		return Ok(skipped(SkipReason::MissingVersion, None));
	};
	let once = automation.reentry == "once";

	// Fast path; checked again under the lock below.
	if once && let Some(existing) = find_enrollment(db, automation.id, contact_id).await? {
		return Ok(skipped(SkipReason::AlreadyEnrolled, Some(existing)));
	}

	let stored: Option<(Value,)> =
		sqlx::query_as("SELECT graph FROM automation_version WHERE id = $1 AND automation_id = $2")
			.bind(version_id)
			.bind(automation.id)
			.fetch_optional(db)
			.await?;
	let Some((stored,)) = stored else {
		tracing::warn!(
			automation_id = automation.id,
			version_id,
			"automation version not found; skipped"
		);
		return Ok(skipped(SkipReason::MissingVersion, None));
	};
	let graph = AutomationGraph::from_stored(&stored);
	// Runs take the first edge out of the trigger.
	let Some(first_id) = graph::get_first_action_node_ids(&graph)
		.first()
		.map(|id| id.to_string())
	else {
		tracing::warn!(
			automation_id = automation.id,
			"automation has no steps after the trigger; skipped"
		);
		return Ok(skipped(SkipReason::NoSteps, None));
	};
	let Some(first) = graph::find_node(&graph, &first_id) else {
		tracing::warn!(automation_id = automation.id, node_id = %first_id, "first action node missing; skipped");
		return Ok(skipped(SkipReason::MissingNode, None));
	};

	let at = now();
	let mut delay_ms = 0;
	if first.is("delay") {
		// Refused before anything is written.
		let delay = graph::parse_delay_data(&first.data).map_err(EnrollError::InvalidDelay)?;
		delay_ms = graph::delay_to_ms(delay).max(0);
	}
	let scheduled_for = at + chrono::Duration::milliseconds(delay_ms);
	// TS stores `context ?? {}`.
	let context = context
		.and_then(|c| serde_json::to_value(c).ok())
		.unwrap_or_else(|| Value::Object(Map::new()));

	let mut tx = db.begin().await?;
	// One enroll at a time per automation+contact, so two events arriving
	// together can't both pass the checks below. Same key as TS, so the two
	// runtimes serialize against each other. Released on commit.
	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
		.bind(format!("{}:{contact_id}", automation.id))
		.execute(&mut *tx)
		.await?;
	if once && let Some(existing) = find_enrollment(&mut *tx, automation.id, contact_id).await? {
		tx.rollback().await?;
		tracing::info!(
			automation_id = automation.id,
			"contact already enrolled; skipped"
		);
		return Ok(skipped(SkipReason::AlreadyEnrolled, Some(existing)));
	}

	let enrollment_id = store::new_enrollment_id();
	sqlx::query(
		"INSERT INTO automation_enrollment
		   (id, organization_id, automation_id, version_id, contact_id, status,
		    current_node_id, context, enrolled_at, created_at, updated_at)
		 VALUES ($1, $2, $3, $4, $5, 'active', $6, $7, $8, $8, $8)",
	)
	.bind(&enrollment_id)
	.bind(automation.organization_id)
	.bind(automation.id)
	.bind(version_id)
	.bind(contact_id)
	.bind(&first_id)
	.bind(&context)
	.bind(at)
	.execute(&mut *tx)
	.await?;

	if automation.reentry == "restart" {
		// The run in progress ends here; its queued steps skip themselves once
		// they see it is cancelled.
		let replaced: Vec<(String,)> = sqlx::query_as(
			"UPDATE automation_enrollment
			 SET status = 'cancelled', cancelled_at = $4, replaced_by_enrollment_id = $3, updated_at = $4
			 WHERE automation_id = $1 AND contact_id = $2 AND status = 'active' AND id <> $3
			 RETURNING id",
		)
		.bind(automation.id)
		.bind(contact_id)
		.bind(&enrollment_id)
		.bind(at)
		.fetch_all(&mut *tx)
		.await?;
		if !replaced.is_empty() {
			tracing::info!(
				automation_id = automation.id,
				enrollment_id = %enrollment_id,
				replaced = replaced.len(),
				"re-entry cancelled the run in progress"
			);
		}
	}

	// Same transaction as the enrollment: an active run always has a pending
	// first step for the worker (or the sweeper) to pick up.
	let step_run_id = store::insert_step_run(
		&mut *tx,
		&enrollment_id,
		automation.organization_id,
		&first_id,
		&first.node_type,
		scheduled_for,
	)
	.await?;
	tx.commit().await?;

	// After commit. A Redis outage doesn't undo the enrollment: the sweeper
	// queues the pending step once it is due.
	let step = EnqueueStep {
		enrollment_id: enrollment_id.clone(),
		step_run_id: step_run_id.clone(),
		organization_id: automation.organization_id.to_string(),
		delay: std::time::Duration::from_millis(delay_ms as u64),
	};
	if let Err(error) = deps.enqueue.enqueue(&step).await {
		tracing::error!(
			enrollment_id = %enrollment_id,
			step_run_id = %step_run_id,
			error = format!("{error:#}"),
			"couldn't queue first automation step; sweeper will retry"
		);
	}
	tracing::info!(
		automation_id = automation.id,
		enrollment_id = %enrollment_id,
		first_node_id = %first_id,
		delay_ms,
		"contact enrolled in automation"
	);
	Ok(EnrollOutcome::Enrolled {
		enrollment_id,
		step_run_id,
		delay_ms,
	})
}

async fn find_enrollment<'e>(
	executor: impl sqlx::PgExecutor<'e>,
	automation_id: &str,
	contact_id: &str,
) -> sqlx::Result<Option<String>> {
	let row: Option<(String,)> = sqlx::query_as(
		"SELECT id FROM automation_enrollment WHERE automation_id = $1 AND contact_id = $2 LIMIT 1",
	)
	.bind(automation_id)
	.bind(contact_id)
	.fetch_optional(executor)
	.await?;
	Ok(row.map(|(id,)| id))
}

/// `enrollContactInMatchingAutomations`.
pub async fn enroll_matching(
	db: &PgPool,
	deps: &Deps,
	organization_id: &str,
	contact_id: &str,
	trigger_event: &str,
	properties: Map<String, Value>,
) -> anyhow::Result<u64> {
	let automations: Vec<(String, Option<String>, String)> = sqlx::query_as(
		"SELECT id, active_version_id, reentry::text FROM automation
		 WHERE organization_id = $1 AND status = 'active' AND trigger_event = $2 AND deleted_at IS NULL
		 ORDER BY created_at, id",
	)
	.bind(organization_id)
	.bind(trigger_event)
	.fetch_all(db)
	.await?;

	let mut enrolled = 0;
	for (id, version, reentry) in &automations {
		let automation = AutomationRef {
			id,
			organization_id,
			active_version_id: version.as_deref(),
			reentry,
		};
		let context = EnrollContext {
			event_key: Some(trigger_event.to_string()),
			properties: properties.clone(),
		};
		match enroll_contact(db, deps, automation, contact_id, Some(context)).await {
			Ok(EnrollOutcome::Enrolled { .. }) => enrolled += 1,
			Ok(EnrollOutcome::Skipped { .. }) => {}
			Err(error) => tracing::error!(
				automation_id = %id,
				error = %error,
				"failed to enroll contact in automation"
			),
		}
	}
	Ok(enrolled)
}
