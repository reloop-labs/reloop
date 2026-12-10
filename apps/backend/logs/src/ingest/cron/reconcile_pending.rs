//! `reconcile-stuck-pending`, every 5 minutes.
//!
//! Pending is never terminal: SMTP log-incoming inserts pending and the
//! kumomta worker moves it on Reception/Delivery/Bounce/etc. If no
//! `email_event` arrived within 15 minutes, Kumo never emitted Reception
//! (NATS publish failed, worker down, message lost), so the email is marked
//! failed and the dashboard stops showing a stuck "Pending". Rows with events
//! (e.g. deferred retries) are left alone; Kumo Expiration fails them if
//! delivery never succeeds.
//!
//! # Progress
//!
//! Each run takes the 100 oldest stuck rows that have no event. Rows with
//! events are skipped in the query itself, so any number of long-deferred
//! emails can never fill the batch and hide real orphans behind them.
//!
//! # Concurrency
//!
//! Candidates are locked (`FOR UPDATE SKIP LOCKED`, so a row the kumomta
//! subscriber or another replica holds is left for the next run), then
//! checked for events again in a new statement under the lock; the kumomta
//! subscriber stores events holding the same lock. Only rows still pending
//! are updated, and `email.failed` is published only for rows actually
//! changed. (TS selected, then updated by
//! id, so a Reception handled in between was overwritten with "failed".)

use chrono::Duration;
use reloop_service::bus::events;
use serde::Serialize;
use sqlx::PgPool;

use crate::{
	ingest::{IngestContext, kumomta::EmailFailedPayload},
	js::{iso_utc, now_ms},
};

pub const NAME: &str = "reconcile-stuck-pending";
pub const PATTERN: &str = "*/5 * * * *";
pub const STUCK_AFTER_MINUTES: i64 = 15;
const BATCH_LIMIT: i64 = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Reconciled {
	pub id: String,
	pub organization_id: String,
}

/// `reconcileStuckPending`. Returns the emails marked failed.
pub async fn reconcile_stuck_pending(db: &PgPool) -> anyhow::Result<Vec<Reconciled>> {
	reconcile_stuck_pending_in(db, None).await
}

/// [`reconcile_stuck_pending`], optionally limited to one organization
/// (tests).
pub(crate) async fn reconcile_stuck_pending_in(
	db: &PgPool,
	organization_id: Option<&str>,
) -> anyhow::Result<Vec<Reconciled>> {
	let cutoff = now_ms() - Duration::minutes(STUCK_AFTER_MINUTES);
	let mut tx = db.begin().await?;
	let candidates: Vec<String> = sqlx::query_scalar(
		"SELECT e.id FROM email_log e
		 WHERE e.status = 'pending' AND e.created_at < $1
		   AND ($3::text IS NULL OR e.organization_id = $3)
		   AND NOT EXISTS (SELECT 1 FROM email_event ev WHERE ev.email_log_id = e.id)
		 ORDER BY e.created_at, e.id
		 LIMIT $2
		 FOR UPDATE OF e SKIP LOCKED",
	)
	.bind(cutoff.naive_utc())
	.bind(BATCH_LIMIT)
	.bind(organization_id)
	.fetch_all(&mut *tx)
	.await?;
	if candidates.is_empty() {
		tx.commit().await?;
		return Ok(Vec::new());
	}
	// A new statement sees events committed while the candidates were being
	// locked; with the locks held, no more can arrive.
	let now = now_ms().naive_utc();
	let reconciled = sqlx::query_as(
		"UPDATE email_log SET status = 'failed', error_message = $2, failed_at = $3, updated_at = $3
		 WHERE id = ANY($1) AND status = 'pending'
		   AND NOT EXISTS (SELECT 1 FROM email_event ev WHERE ev.email_log_id = email_log.id)
		 RETURNING id, organization_id",
	)
	.bind(&candidates)
	.bind(format!(
		"No Reception from KumoMTA within {STUCK_AFTER_MINUTES} minutes (stuck pending, auto-reconciled)"
	))
	.bind(now)
	.fetch_all(&mut *tx)
	.await?;
	tx.commit().await?;
	Ok(reconciled)
}

pub async fn run(ctx: &IngestContext) -> anyhow::Result<()> {
	let reconciled = reconcile_stuck_pending(&ctx.db)
		.await
		.inspect_err(|error| {
			tracing::error!(
				error = format!("{error:#}"),
				"Failed to reconcile stuck pending emails"
			);
		})?;
	if reconciled.is_empty() {
		return Ok(());
	}
	let timestamp = iso_utc(now_ms());
	for row in &reconciled {
		let payload = EmailFailedPayload {
			organization_id: row.organization_id.clone(),
			email_log_id: row.id.clone(),
			error_message: "Delivery failed: no Reception from mail server".to_string(),
			timestamp: timestamp.clone(),
		};
		let _ = ctx.bus.publish(events::EMAIL_FAILED, &payload).await;
	}
	tracing::warn!(
		count = reconciled.len(),
		"Reconciled {} stuck pending email(s) to failed",
		reconciled.len()
	);
	Ok(())
}
