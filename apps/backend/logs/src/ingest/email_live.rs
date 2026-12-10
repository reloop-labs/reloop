//! `email.sent` / `scheduled` / `opened` / `clicked` / `failed` → live
//! updates for this instance's WebSocket clients. No queue group, so every
//! replica receives every event and serves its own clients; the database
//! writes stay with the queued workers.

use reloop_service::bus::{Bus, events};
use serde::Deserialize;
use sqlx::PgPool;

use crate::live::{LiveHub, broadcast_email_log_live};

pub const SUBJECTS: [&str; 5] = [
	events::EMAIL_SENT,
	events::EMAIL_SCHEDULED,
	events::EMAIL_OPENED,
	events::EMAIL_CLICKED,
	events::EMAIL_FAILED,
];

/// The one field of the email event payloads this needs; the rest of the
/// payload is skipped while decoding, not copied.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailEventPayload {
	pub email_log_id: String,
}

pub fn subscribe(bus: &Bus, db: &PgPool, live: &LiveHub) {
	for subject in SUBJECTS {
		let (db, live) = (db.clone(), live.clone());
		bus.subscribe(subject, None, move |payload: EmailEventPayload| {
			let (db, live) = (db.clone(), live.clone());
			async move {
				broadcast_email_log_live(&live, &db, &payload.email_log_id).await;
				Ok(())
			}
		});
	}
}
