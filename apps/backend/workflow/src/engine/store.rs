//! Every SQL statement the engine runs. Each state change is conditional on
//! the current state, so racing workers (two runtimes, a stalled-job re-run,
//! the sweeper) and a cancel can never both act on one row.
//!
//! ```text
//!   step run:   pending ──claim──▶ running ──finish──▶ completed | skipped | failed
//!                  ▲                  │
//!                  └──retry / stale───┘
//!   enrollment: active ──▶ completed | cancelled | failed   (only from active)
//! ```

use chrono::{NaiveDateTime, Utc};
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};

use super::limits::{MAX_STEPS_PER_ENROLLMENT, truncate_error};

/// Timestamps are written with millisecond precision, like `new Date()`, so
/// a claim token read back compares equal.
pub fn now() -> NaiveDateTime {
	let now = Utc::now().naive_utc();
	now - chrono::Duration::nanoseconds(i64::from(
		now.and_utc().timestamp_subsec_nanos() % 1_000_000,
	))
}

pub fn new_step_run_id() -> String {
	format!("astep_{}", cuid2::create_id())
}

pub fn new_enrollment_id() -> String {
	format!("enr_{}", cuid2::create_id())
}

/// Proof that this worker owns a step run. `started_at` doubles as the claim
/// token: if the sweeper hands a stale run to another worker, that worker's
/// claim gets a new `started_at` and this one can no longer write the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepClaim {
	pub id: String,
	pub node_id: String,
	pub started_at: NaiveDateTime,
}

/// `claimStepRun`: `pending → running` as one conditional UPDATE. `None`
/// when the row is missing, belongs to another enrollment, or someone else
/// already has it.
pub async fn claim(
	db: &PgPool,
	step_run_id: &str,
	enrollment_id: &str,
) -> sqlx::Result<Option<StepClaim>> {
	let started_at = now();
	let row: Option<(String, String)> = sqlx::query_as(
		"UPDATE automation_step_run SET status = 'running', started_at = $3, updated_at = $3
		 WHERE id = $1 AND enrollment_id = $2 AND status = 'pending'
		 RETURNING id, node_id",
	)
	.bind(step_run_id)
	.bind(enrollment_id)
	.bind(started_at)
	.fetch_optional(db)
	.await?;
	Ok(row.map(|(id, node_id)| StepClaim {
		id,
		node_id,
		started_at,
	}))
}

/// Everything a step needs, in one round trip. The automation, version and
/// contact are joined only within the enrollment's own organization.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RunContext {
	pub organization_id: String,
	pub automation_id: String,
	pub contact_id: String,
	pub enrollment_status: String,
	pub context: Value,
	pub automation_found: bool,
	pub automation_user_id: Option<String>,
	pub automation_status: Option<String>,
	pub automation_deleted: bool,
	pub graph: Option<Value>,
	pub contact_found: bool,
	pub contact_email: Option<String>,
	pub contact_first_name: Option<String>,
	pub contact_last_name: Option<String>,
	pub contact_status: Option<String>,
	pub contact_deleted: bool,
}

pub async fn load_run(db: &PgPool, enrollment_id: &str) -> sqlx::Result<Option<RunContext>> {
	sqlx::query_as(
		"SELECT e.organization_id, e.automation_id, e.contact_id,
		        e.status::text AS enrollment_status, e.context,
		        (a.id IS NOT NULL) AS automation_found, a.user_id AS automation_user_id,
		        a.status::text AS automation_status,
		        (a.deleted_at IS NOT NULL) AS automation_deleted,
		        v.graph,
		        (c.id IS NOT NULL) AS contact_found, c.email AS contact_email,
		        c.first_name AS contact_first_name, c.last_name AS contact_last_name,
		        c.status::text AS contact_status,
		        (c.deleted_at IS NOT NULL) AS contact_deleted
		 FROM automation_enrollment e
		 LEFT JOIN automation a
		   ON a.id = e.automation_id AND a.organization_id = e.organization_id
		 LEFT JOIN automation_version v
		   ON v.id = e.version_id AND v.automation_id = e.automation_id
		 LEFT JOIN contact c
		   ON c.id = e.contact_id AND c.organization_id = e.organization_id
		 WHERE e.id = $1",
	)
	.bind(enrollment_id)
	.fetch_optional(db)
	.await
}

/// How a claimed step ends. `Pending` hands it back for a retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
	Completed,
	Skipped,
	Failed,
	Pending,
}

impl StepStatus {
	fn as_str(self) -> &'static str {
		match self {
			Self::Completed => "completed",
			Self::Skipped => "skipped",
			Self::Failed => "failed",
			Self::Pending => "pending",
		}
	}
}

/// How a run ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
	Completed,
	Cancelled,
	Failed,
}

impl RunStatus {
	fn as_str(self) -> &'static str {
		match self {
			Self::Completed => "completed",
			Self::Cancelled => "cancelled",
			Self::Failed => "failed",
		}
	}
}

/// `finishStep`: writes the outcome only while this claim still owns the
/// row. `error: None` clears an earlier attempt's error.
pub async fn finish_step<'e>(
	executor: impl PgExecutor<'e>,
	claim: &StepClaim,
	status: StepStatus,
	error: Option<&str>,
	email_log_id: Option<&str>,
) -> sqlx::Result<bool> {
	let at = now();
	let retry = status == StepStatus::Pending;
	let row: Option<(String,)> = sqlx::query_as(
		"UPDATE automation_step_run SET
		   status = $2::text::automation_step_run_status,
		   error = $3,
		   email_log_id = COALESCE($4, email_log_id),
		   started_at = CASE WHEN $5 THEN NULL ELSE started_at END,
		   finished_at = CASE WHEN $5 THEN NULL ELSE $6 END,
		   updated_at = $6
		 WHERE id = $1 AND status = 'running' AND started_at = $7
		 RETURNING id",
	)
	.bind(&claim.id)
	.bind(status.as_str())
	.bind(error.map(truncate_error))
	.bind(email_log_id)
	.bind(retry)
	.bind(at)
	.bind(claim.started_at)
	.fetch_optional(executor)
	.await?;
	Ok(row.is_some())
}

/// `setEnrollmentStatus`: ends an active run; a run already ended (e.g.
/// cancelled) keeps its state.
pub async fn set_enrollment_status<'e>(
	executor: impl PgExecutor<'e>,
	enrollment_id: &str,
	status: RunStatus,
) -> sqlx::Result<bool> {
	let at = now();
	let result = sqlx::query(
		"UPDATE automation_enrollment SET
		   status = $2::text::automation_enrollment_status,
		   completed_at = CASE WHEN $2 = 'completed' THEN $3 ELSE completed_at END,
		   cancelled_at = CASE WHEN $2 = 'cancelled' THEN $3 ELSE cancelled_at END,
		   updated_at = $3
		 WHERE id = $1 AND status = 'active'",
	)
	.bind(enrollment_id)
	.bind(status.as_str())
	.bind(at)
	.execute(executor)
	.await?;
	Ok(result.rows_affected() > 0)
}

/// `endRun`: the step's final outcome and the run's end state, together.
pub async fn end_run(
	db: &PgPool,
	claim: &StepClaim,
	step: StepStatus,
	error: &str,
	enrollment_id: &str,
	run: RunStatus,
) -> sqlx::Result<()> {
	let mut tx = db.begin().await?;
	if finish_step(&mut *tx, claim, step, Some(error), None).await? {
		set_enrollment_status(&mut *tx, enrollment_id, run).await?;
	}
	tx.commit().await
}

/// Where the run goes after a completed step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
	End,
	Invalid(String),
	Step {
		node_id: String,
		node_type: String,
		delay: std::time::Duration,
	},
}

/// What [`advance`] committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advanced {
	/// Another worker owns the step now; nothing was written.
	Lost,
	/// The run ended (completed, failed, capped, or cancelled meanwhile).
	Ended,
	/// The next step run, to queue after commit.
	Next {
		step_run_id: String,
		delay: std::time::Duration,
	},
}

/// Finishing this step and creating the next one commit together, so a
/// crash can't leave a completed step with no successor and the run
/// `active` forever.
pub async fn advance(
	db: &PgPool,
	claim: &StepClaim,
	email_log_id: Option<&str>,
	enrollment_id: &str,
	organization_id: &str,
	next: &Next,
) -> sqlx::Result<Advanced> {
	let mut tx = db.begin().await?;
	if !finish_step(&mut *tx, claim, StepStatus::Completed, None, email_log_id).await? {
		tx.rollback().await?;
		return Ok(Advanced::Lost);
	}
	let outcome = match next {
		Next::End => {
			set_enrollment_status(&mut *tx, enrollment_id, RunStatus::Completed).await?;
			Advanced::Ended
		}
		Next::Invalid(reason) => {
			tracing::warn!(enrollment_id, step_run_id = %claim.id, reason, "automation run cannot advance");
			set_enrollment_status(&mut *tx, enrollment_id, RunStatus::Failed).await?;
			Advanced::Ended
		}
		Next::Step {
			node_id,
			node_type,
			delay,
		} => {
			insert_next(
				&mut tx,
				enrollment_id,
				organization_id,
				node_id,
				node_type,
				*delay,
			)
			.await?
		}
	};
	tx.commit().await?;
	Ok(outcome)
}

async fn insert_next(
	tx: &mut Transaction<'_, Postgres>,
	enrollment_id: &str,
	organization_id: &str,
	node_id: &str,
	node_type: &str,
	delay: std::time::Duration,
) -> sqlx::Result<Advanced> {
	let (steps,): (i64,) =
		sqlx::query_as("SELECT count(*) FROM automation_step_run WHERE enrollment_id = $1")
			.bind(enrollment_id)
			.fetch_one(&mut **tx)
			.await?;
	if steps >= MAX_STEPS_PER_ENROLLMENT {
		tracing::error!(
			enrollment_id,
			steps,
			"enrollment hit the step cap; failing the run"
		);
		set_enrollment_status(&mut **tx, enrollment_id, RunStatus::Failed).await?;
		return Ok(Advanced::Ended);
	}
	let at = now();
	// Only an active run moves on (a cancel may have landed meanwhile).
	let moved = sqlx::query(
		"UPDATE automation_enrollment SET current_node_id = $2, updated_at = $3
		 WHERE id = $1 AND status = 'active'",
	)
	.bind(enrollment_id)
	.bind(node_id)
	.bind(at)
	.execute(&mut **tx)
	.await?;
	if moved.rows_affected() == 0 {
		return Ok(Advanced::Ended);
	}
	let scheduled_for = at + chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::zero());
	let id = insert_step_run(
		&mut **tx,
		enrollment_id,
		organization_id,
		node_id,
		node_type,
		scheduled_for,
	)
	.await?;
	Ok(Advanced::Next {
		step_run_id: id,
		delay,
	})
}

/// A new `pending` step run.
pub async fn insert_step_run<'e>(
	executor: impl PgExecutor<'e>,
	enrollment_id: &str,
	organization_id: &str,
	node_id: &str,
	node_type: &str,
	scheduled_for: NaiveDateTime,
) -> sqlx::Result<String> {
	let id = new_step_run_id();
	let at = now();
	sqlx::query(
		"INSERT INTO automation_step_run
		   (id, enrollment_id, organization_id, node_id, node_type, status, scheduled_for, created_at, updated_at)
		 VALUES ($1, $2, $3, $4, $5, 'pending', $6, $7, $7)",
	)
	.bind(&id)
	.bind(enrollment_id)
	.bind(organization_id)
	.bind(node_id)
	.bind(node_type)
	.bind(scheduled_for)
	.bind(at)
	.execute(executor)
	.await?;
	Ok(id)
}

/// Emails this automation sent this contact since `since`, across all of
/// the contact's runs (`assertUnderSendCap`).
pub async fn sends_since(
	db: &PgPool,
	automation_id: &str,
	contact_id: &str,
	since: NaiveDateTime,
) -> sqlx::Result<i64> {
	let (n,): (i64,) = sqlx::query_as(
		"SELECT count(*) FROM automation_step_run s
		 JOIN automation_enrollment e ON e.id = s.enrollment_id
		 WHERE e.automation_id = $1 AND e.contact_id = $2
		   AND s.node_type = 'send_email' AND s.status = 'completed' AND s.finished_at > $3",
	)
	.bind(automation_id)
	.bind(contact_id)
	.bind(since)
	.fetch_one(db)
	.await?;
	Ok(n)
}

/// The contact's custom property values (`name`, `value`), for conditions.
pub async fn contact_properties(
	db: &PgPool,
	organization_id: &str,
	contact_id: &str,
) -> sqlx::Result<Vec<(String, String)>> {
	sqlx::query_as(
		"SELECT p.property_name, v.value FROM contact_property_value v
		 JOIN contact_property p ON p.id = v.property_id
		 WHERE v.contact_id = $1 AND v.organization_id = $2 AND v.deleted_at IS NULL
		 ORDER BY v.created_at, v.id",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// Cancels one active run of `organization_id`.
pub async fn cancel_enrollment(
	db: &PgPool,
	organization_id: &str,
	enrollment_id: &str,
) -> sqlx::Result<bool> {
	let at = now();
	let result = sqlx::query(
		"UPDATE automation_enrollment SET status = 'cancelled', cancelled_at = $3, updated_at = $3
		 WHERE id = $1 AND organization_id = $2 AND status = 'active'",
	)
	.bind(enrollment_id)
	.bind(organization_id)
	.bind(at)
	.execute(db)
	.await?;
	Ok(result.rows_affected() > 0)
}

/// Sweeper half 1: steps left `running` since before `stale_before` go back
/// to `pending`. Re-checked in the UPDATE so a step that just finished
/// isn't reopened. Returns how many were reset.
pub async fn reset_stale(
	db: &PgPool,
	stale_before: NaiveDateTime,
	at: NaiveDateTime,
	organization_id: Option<&str>,
	limit: i64,
) -> sqlx::Result<u64> {
	let result = sqlx::query(
		"UPDATE automation_step_run SET status = 'pending', started_at = NULL,
		   error = 'The worker running this step stopped. Trying again.', updated_at = $2
		 WHERE id IN (
		   SELECT id FROM automation_step_run
		   WHERE status = 'running' AND started_at < $1
		     AND ($3::text IS NULL OR organization_id = $3)
		   LIMIT $4
		 )
		 AND status = 'running' AND started_at < $1",
	)
	.bind(stale_before)
	.bind(at)
	.bind(organization_id)
	.bind(limit)
	.execute(db)
	.await?;
	Ok(result.rows_affected())
}

/// A due pending step of an active run.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct DueStep {
	pub step_run_id: String,
	pub enrollment_id: String,
	pub organization_id: String,
}

/// Sweeper half 2: pending steps of active runs scheduled before
/// `due_before`, oldest first.
pub async fn due_steps(
	db: &PgPool,
	due_before: NaiveDateTime,
	organization_id: Option<&str>,
	limit: i64,
) -> sqlx::Result<Vec<DueStep>> {
	sqlx::query_as(
		"SELECT s.id AS step_run_id, s.enrollment_id, s.organization_id
		 FROM automation_step_run s
		 JOIN automation_enrollment e ON e.id = s.enrollment_id
		 WHERE s.status = 'pending' AND s.scheduled_for <= $1 AND e.status = 'active'
		   AND ($2::text IS NULL OR s.organization_id = $2)
		 ORDER BY s.scheduled_for
		 LIMIT $3",
	)
	.bind(due_before)
	.bind(organization_id)
	.bind(limit)
	.fetch_all(db)
	.await
}
