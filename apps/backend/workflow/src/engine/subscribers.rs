//! Contact events that end runs (`subscribers/automation.subscriber.ts`).
//! Same subjects and queue group as TS, so during a cutover each event is
//! handled by exactly one of the two services.
//!
//! Automations no longer enroll from platform events; enrollment happens
//! when a custom event is tracked (`POST /v1/events/track`) or a contact is
//! enrolled by hand. These only cancel in-flight runs of a contact who can no
//! longer receive mail.
//!
//! Core NATS is at-most-once, so a missed event only means the run is ended
//! by its next step instead (the executor re-checks the contact).

use reloop_service::bus::{Bus, events};
use serde::Deserialize;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::store::now;

pub const QUEUE_GROUP: &str = "automation-enroll-workers";

/// The part of `ContactLifecyclePayload` this needs.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactEvent {
	pub organization_id: String,
	pub contact_id: String,
}

pub fn spawn(bus: &Bus, db: &PgPool) -> Vec<JoinHandle<()>> {
	[
		(events::CONTACT_UNSUBSCRIBED, "unsubscribed"),
		(events::CONTACT_BLOCKED, "blocked"),
		(events::CONTACT_DELETED, "deleted"),
	]
	.into_iter()
	.map(|(subject, reason)| {
		let db = db.clone();
		bus.subscribe(subject, Some(QUEUE_GROUP), move |event: ContactEvent| {
			let db = db.clone();
			async move {
				let cancelled = cancel_for_unsendable_contact(&db, &event).await?;
				if cancelled > 0 {
					tracing::info!(
						contact_id = %event.contact_id,
						cancelled,
						reason,
						"cancelled active enrollments for contact"
					);
				}
				Ok(())
			}
		})
	})
	.collect()
}

/// Cancels the contact's active runs, but only while the database agrees the
/// contact can't be mailed (gone, deleted, unsubscribed or blocked) and only
/// runs of the organization that owns the contact: the event's claim is not
/// trusted on its own, and a stale event (the contact re-subscribed since)
/// changes nothing.
pub async fn cancel_for_unsendable_contact(db: &PgPool, event: &ContactEvent) -> sqlx::Result<u64> {
	if event.organization_id.is_empty() || event.contact_id.is_empty() {
		return Ok(0);
	}
	let at = now();
	let result = sqlx::query(
		"UPDATE automation_enrollment e
		 SET status = 'cancelled', cancelled_at = $3, updated_at = $3
		 WHERE e.organization_id = $1 AND e.contact_id = $2 AND e.status = 'active'
		   AND NOT EXISTS (
		     SELECT 1 FROM contact c
		     WHERE c.id = $2 AND c.organization_id = $1 AND c.deleted_at IS NULL
		       AND c.status NOT IN ('unsubscribed', 'blocked')
		   )",
	)
	.bind(&event.organization_id)
	.bind(&event.contact_id)
	.bind(at)
	.execute(db)
	.await?;
	Ok(result.rows_affected())
}
