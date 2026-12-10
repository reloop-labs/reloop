//! Kumo delivery log records → `email_event` rows and `email_log` status,
//! plus `email.failed`.
//!
//! # Ordering
//!
//! TS handled one record at a time per process, so per email the status
//! followed the order the records arrived in (Reception, then Delivery, ...).
//! Here records are handled concurrently, so a Delivery can be handled
//! before its Reception, and with several recipients per `email_log` their
//! records interleave. To keep the outcome of in-order processing:
//!
//! - Each record that changes `email_log` runs in a transaction holding the
//!   row lock (`SELECT ... FOR UPDATE`), so records for one email apply one
//!   at a time, and `reconcile-pending` sees their events once it locks.
//! - A record only moves the status if no Kumo record already stored for the
//!   email is newer (by Kumo timestamp, ties broken by lifecycle stage
//!   sent < delivered < bounced < complaint). In-order delivery gives exactly
//!   the TS result; a late, older record (e.g. Reception after Delivery) no
//!   longer rolls the status back. Its other columns (`sent_at`, error text,
//!   ...) are still filled when empty, which is what processing the records in
//!   order would have left, and its `email.failed` is still published.

use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use reloop_service::bus::events;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::{
	IngestContext,
	kumomta_event::{KumomtaEvent, event_type_for, status_for},
};
use crate::{
	email_status::{EmailStatus, EventType, STAGE_SQL},
	js::{iso_utc, now_ms, truthy_str},
	live::broadcast_email_log_live,
};

pub const QUEUE: &str = "logs-kumomta-worker";

/// `EmailFailedPayload`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EmailFailedPayload {
	pub organization_id: String,
	pub email_log_id: String,
	pub error_message: String,
	pub timestamp: String,
}

/// What one record does to `email_log`, decided without the database.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
	pub event_type: Option<EventType>,
	pub status: Option<EmailStatus>,
	pub sent_at: bool,
	pub delivered_at: bool,
	pub failed_at: bool,
	pub provider_message_id: Option<String>,
	pub error_message: Option<String>,
}

/// The mapping and `updateData` of the TS handler for a non-Rejection record.
pub fn plan(event: &KumomtaEvent) -> Plan {
	let kind = event.kind().unwrap_or_default();
	let mut plan = Plan {
		event_type: event_type_for(kind),
		status: status_for(kind),
		sent_at: false,
		delivered_at: false,
		failed_at: false,
		provider_message_id: None,
		error_message: None,
	};
	// Over-quota mailbox: surface the first 452 as a bounce, not a deferred
	// retry.
	let over_quota = kind == "TransientFailure" && event.is_over_quota();
	if over_quota {
		plan.event_type = Some(EventType::Bounced);
		plan.status = Some(EmailStatus::Bounced);
	}
	if plan.status.is_none() {
		return plan;
	}
	let content = event.response_content();
	match kind {
		"Reception" => {
			plan.sent_at = true;
			plan.provider_message_id = event.id().map(str::to_string);
		}
		"Delivery" => {
			plan.delivered_at = true;
			plan.provider_message_id = event.id().map(str::to_string);
		}
		"Bounce" | "AdminBounce" | "OOB" => {
			plan.failed_at = true;
			plan.error_message = Some(event.format_error_message());
		}
		"Expiration" => {
			plan.failed_at = true;
			plan.error_message = Some(format!(
				"Message expired: {}",
				content.unwrap_or("delivery timeout")
			));
		}
		"Feedback" => {
			plan.error_message = Some(format!(
				"Feedback loop: {}",
				content.unwrap_or("spam complaint")
			));
		}
		"TransientFailure" if over_quota => {
			plan.failed_at = true;
			plan.error_message = Some(format!(
				"Mailbox full (no retry): {}",
				content.unwrap_or("recipient inbox out of storage")
			));
		}
		_ => {}
	}
	plan
}

/// `X-Email-Log-ID` from headers, else meta (`||`: empty counts as absent).
fn header_email_log_id(event: &KumomtaEvent) -> Option<String> {
	truthy_str(event.header("X-Email-Log-ID"))
		.or_else(|| truthy_str(event.meta("X-Email-Log-ID")))
		.map(str::to_string)
}

/// The email a record is about: its `X-Email-Log-ID`, else the email whose
/// `provider_message_id` is Kumo's id for the message.
async fn resolve_email_log_id(db: &PgPool, event: &KumomtaEvent) -> anyhow::Result<Option<String>> {
	if let Some(id) = header_email_log_id(event) {
		return Ok(Some(id));
	}
	let Some(kumo_id) = event.id() else {
		return Ok(None);
	};
	Ok(
		sqlx::query_scalar("SELECT id FROM email_log WHERE provider_message_id = $1 LIMIT 1")
			.bind(kumo_id)
			.fetch_optional(db)
			.await?,
	)
}

pub async fn handle(ctx: &IngestContext, event: KumomtaEvent) -> anyhow::Result<()> {
	if let Err(error) = process(ctx, &event).await {
		tracing::error!(
			error = format!("{error:#}"),
			kumomta_id = ?event.get("id"),
			r#type = ?event.get("type"),
			"Failed to process KumoMTA log event"
		);
	}
	Ok(())
}

/// `(organization_id, domain_id)` of the email.
async fn email_owner(db: &PgPool, email_log_id: &str) -> anyhow::Result<Option<(String, String)>> {
	Ok(
		sqlx::query_as("SELECT organization_id, domain_id FROM email_log WHERE id = $1")
			.bind(email_log_id)
			.fetch_optional(db)
			.await?,
	)
}

async fn process(ctx: &IngestContext, event: &KumomtaEvent) -> anyhow::Result<()> {
	let Some(email_log_id) = resolve_email_log_id(&ctx.db, event).await? else {
		log_unresolved(event);
		return Ok(());
	};
	let Some((organization_id, domain_id)) = email_owner(&ctx.db, &email_log_id).await? else {
		tracing::warn!(
			email_log_id,
			kumomta_id = ?event.get("id"),
			"KumoMTA event for an email_log that does not exist, skipping"
		);
		return Ok(());
	};
	if !event.claims_match(&organization_id, &domain_id) {
		tracing::warn!(
			email_log_id,
			organization_id,
			kumomta_id = ?event.get("id"),
			"KumoMTA event's X-Org-ID / X-Domain-ID do not match its email_log, skipping"
		);
		return Ok(());
	}
	if event.kind() == Some("Rejection") {
		tracing::debug!(
			email_log_id,
			kumomta_id = ?event.get("id"),
			"KumoMTA Rejection event received (no status change)"
		);
	} else {
		let plan = plan(event);
		match plan.status {
			Some(status) => {
				apply_status(ctx, event, &email_log_id, &organization_id, &plan, status).await?
			}
			None => store_event_only(&ctx.db, event, &email_log_id, plan.event_type).await?,
		}
	}
	broadcast_email_log_live(&ctx.live, &ctx.db, &email_log_id).await;
	Ok(())
}

/// Recipient addresses are personal data: they are only logged at debug.
fn log_unresolved(event: &KumomtaEvent) {
	// Pre-queue rejections (and any record without an id) are expected noise.
	if event.kind() == Some("Rejection") || event.id().is_none_or(str::is_empty) {
		tracing::debug!(
			kumomta_id = ?event.get("id"),
			r#type = ?event.get("type"),
			recipient = ?event.get("recipient"),
			"KumoMTA event missing X-Email-Log-ID header and provider tracking ID, skipping"
		);
	} else {
		tracing::warn!(
			kumomta_id = ?event.get("id"),
			r#type = ?event.get("type"),
			"KumoMTA event missing X-Email-Log-ID header and provider tracking ID, skipping"
		);
	}
}

/// A record that leaves the status alone (a deferral): stores its event, if
/// it maps to one.
async fn store_event_only(
	db: &PgPool,
	event: &KumomtaEvent,
	email_log_id: &str,
	event_type: Option<EventType>,
) -> anyhow::Result<()> {
	match event_type {
		Some(event_type) => {
			// Locked like the status path, so reconcile-pending (which locks
			// the row before looking for events) never misses this event.
			let mut tx = db.begin().await?;
			lock_email_log(&mut tx, email_log_id).await?;
			let at = event.timestamp();
			insert_event(
				&mut tx,
				email_log_id,
				event_type,
				&event.event_metadata(),
				at,
			)
			.await?;
			tx.commit().await?;
		}
		None => tracing::debug!(
			r#type = ?event.get("type"),
			email_log_id,
			kumomta_id = ?event.get("id"),
			"KumoMTA event received (no email_event mapping)"
		),
	}
	tracing::info!(
		email_log_id,
		r#type = ?event.get("type"),
		kumomta_id = ?event.get("id"),
		response_code = ?event.response("code"),
		"Stored {} event (no status change)",
		event_type.map_or("unmapped", EventType::as_str)
	);
	Ok(())
}

/// A status-changing record: stores its event and updates the email under
/// the row lock, then publishes `email.failed` for failures and bounces.
async fn apply_status(
	ctx: &IngestContext,
	event: &KumomtaEvent,
	email_log_id: &str,
	organization_id: &str,
	plan: &Plan,
	status: EmailStatus,
) -> anyhow::Result<()> {
	// Every status maps to an event type.
	let event_type = plan.event_type.unwrap_or(EventType::Bounced);
	let at = event.timestamp();

	let mut tx = ctx.db.begin().await?;
	lock_email_log(&mut tx, email_log_id).await?;
	let superseded = has_newer_record(&mut tx, email_log_id, event_type, at).await?;
	insert_event(
		&mut tx,
		email_log_id,
		event_type,
		&event.event_metadata(),
		at,
	)
	.await?;
	update_email_log(&mut tx, email_log_id, plan, status, at, superseded).await?;
	tx.commit().await?;

	if matches!(status, EmailStatus::Failed | EmailStatus::Bounced) {
		publish_failed(ctx, email_log_id, organization_id, plan).await;
	}
	if superseded {
		tracing::info!(
			email_log_id,
			r#type = ?event.get("type"),
			event_type = event_type.as_str(),
			kumomta_id = ?event.get("id"),
			"Stored older KumoMTA event; email status already reflects a newer one"
		);
	} else {
		tracing::info!(
			email_log_id,
			r#type = ?event.get("type"),
			event_type = event_type.as_str(),
			new_status = status.as_str(),
			kumomta_id = ?event.get("id"),
			response_code = ?event.response("code"),
			"Email status updated to {}; SMTP response stored on email_event",
			status.as_str()
		);
	}
	Ok(())
}

/// `email.failed`, for the organization that owns the email (from its row,
/// not the record's headers).
async fn publish_failed(
	ctx: &IngestContext,
	email_log_id: &str,
	organization_id: &str,
	plan: &Plan,
) {
	let payload = EmailFailedPayload {
		organization_id: organization_id.to_string(),
		email_log_id: email_log_id.to_string(),
		error_message: plan
			.error_message
			.clone()
			.filter(|m| !m.is_empty())
			.unwrap_or_else(|| "Delivery failed".to_string()),
		timestamp: iso_utc(now_ms()),
	};
	let _ = ctx.bus.publish(events::EMAIL_FAILED, &payload).await;
}

/// Locks the email row; errors like the TS insert's foreign-key violation
/// when the email does not exist.
async fn lock_email_log(tx: &mut PgConnection, email_log_id: &str) -> anyhow::Result<()> {
	let found: Option<String> =
		sqlx::query_scalar("SELECT id FROM email_log WHERE id = $1 FOR UPDATE")
			.bind(email_log_id)
			.fetch_optional(&mut *tx)
			.await?;
	anyhow::ensure!(found.is_some(), "email_log {email_log_id} does not exist");
	Ok(())
}

static HAS_NEWER_RECORD_SQL: LazyLock<String> = LazyLock::new(|| {
	format!(
		"SELECT EXISTS (
			SELECT 1 FROM email_event
			WHERE email_log_id = $1
			  AND metadata->>'source' = 'kumomta'
			  AND type IN ('sent', 'delivered', 'bounced', 'complaint')
			  AND (created_at > $2 OR (created_at = $2 AND {} > $3))
		)",
		*STAGE_SQL
	)
});

/// Whether a Kumo record already stored for the email is newer than one of
/// `event_type` at `at` (by timestamp, then lifecycle stage): the newest
/// record decides the status.
async fn has_newer_record(
	tx: &mut PgConnection,
	email_log_id: &str,
	event_type: EventType,
	at: DateTime<Utc>,
) -> anyhow::Result<bool> {
	Ok(sqlx::query_scalar(&HAS_NEWER_RECORD_SQL)
		.bind(email_log_id)
		.bind(at.naive_utc())
		.bind(event_type.stage())
		.fetch_one(&mut *tx)
		.await?)
}

async fn insert_event(
	tx: &mut PgConnection,
	email_log_id: &str,
	event_type: EventType,
	metadata: &Value,
	at: DateTime<Utc>,
) -> anyhow::Result<()> {
	sqlx::query(
		"INSERT INTO email_event (id, email_log_id, type, metadata, created_at)
		 VALUES ($1, $2, $3::email_event_type, $4, $5)",
	)
	.bind(format!("ev_{}", cuid2::create_id()))
	.bind(email_log_id)
	.bind(event_type.as_str())
	.bind(metadata)
	.bind(at.naive_utc())
	.execute(&mut *tx)
	.await?;
	Ok(())
}

/// The TS `updateData` update. When a newer Kumo record already set the
/// status, `superseded` keeps it and only fills columns that are still empty.
async fn update_email_log(
	tx: &mut PgConnection,
	email_log_id: &str,
	plan: &Plan,
	status: EmailStatus,
	at: DateTime<Utc>,
	superseded: bool,
) -> anyhow::Result<()> {
	let sql = if superseded {
		"UPDATE email_log SET
			updated_at = $2,
			sent_at = CASE WHEN $4 THEN COALESCE(sent_at, $3) ELSE sent_at END,
			delivered_at = CASE WHEN $5 THEN COALESCE(delivered_at, $3) ELSE delivered_at END,
			failed_at = CASE WHEN $6 THEN COALESCE(failed_at, $3) ELSE failed_at END,
			provider_message_id = COALESCE(provider_message_id, $7),
			error_message = COALESCE(error_message, $8)
		 WHERE id = $1"
	} else {
		"UPDATE email_log SET
			status = $9::email_status,
			updated_at = $2,
			sent_at = CASE WHEN $4 THEN $3 ELSE sent_at END,
			delivered_at = CASE WHEN $5 THEN $3 ELSE delivered_at END,
			failed_at = CASE WHEN $6 THEN $3 ELSE failed_at END,
			provider_message_id = COALESCE($7, provider_message_id),
			error_message = COALESCE($8, error_message)
		 WHERE id = $1"
	};
	let mut query = sqlx::query(sql)
		.bind(email_log_id)
		.bind(now_ms().naive_utc())
		.bind(at.naive_utc())
		.bind(plan.sent_at)
		.bind(plan.delivered_at)
		.bind(plan.failed_at)
		.bind(&plan.provider_message_id)
		.bind(&plan.error_message);
	if !superseded {
		query = query.bind(status.as_str());
	}
	query.execute(&mut *tx).await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn plan_for(value: serde_json::Value) -> Plan {
		plan(&KumomtaEvent(value))
	}

	#[test]
	fn reception_and_delivery_record_provider_id() {
		let p = plan_for(json!({ "type": "Reception", "id": "k1" }));
		assert_eq!(p.status, Some(EmailStatus::Sent));
		assert_eq!(p.event_type, Some(EventType::Sent));
		assert!(p.sent_at && !p.delivered_at && !p.failed_at);
		assert_eq!(p.provider_message_id.as_deref(), Some("k1"));
		assert_eq!(p.error_message, None);

		let p = plan_for(json!({ "type": "Delivery", "id": "k1" }));
		assert_eq!(p.status, Some(EmailStatus::Delivered));
		assert!(p.delivered_at && !p.sent_at);
	}

	#[test]
	fn bounces_expirations_and_feedback() {
		let p = plan_for(json!({ "type": "OOB", "response": { "code": 550, "content": "gone" } }));
		assert_eq!(p.status, Some(EmailStatus::Bounced));
		assert!(p.failed_at);
		assert_eq!(p.error_message.as_deref(), Some("SMTP 550 — gone"));

		let p = plan_for(json!({ "type": "Expiration" }));
		assert_eq!(p.status, Some(EmailStatus::Failed));
		assert_eq!(p.event_type, Some(EventType::Bounced));
		assert_eq!(
			p.error_message.as_deref(),
			Some("Message expired: delivery timeout")
		);

		let p = plan_for(json!({ "type": "Feedback", "response": { "content": "abuse" } }));
		assert_eq!(p.status, Some(EmailStatus::Spam));
		assert_eq!(p.event_type, Some(EventType::Complaint));
		assert!(!p.failed_at);
		assert_eq!(p.error_message.as_deref(), Some("Feedback loop: abuse"));
	}

	#[test]
	fn transient_failure_is_deferred_unless_over_quota() {
		let p =
			plan_for(json!({ "type": "TransientFailure", "response": { "content": "try later" } }));
		assert_eq!(p.status, None);
		assert_eq!(p.event_type, Some(EventType::Deferred));

		let p = plan_for(
			json!({ "type": "TransientFailure", "response": { "code": 452, "content": "Mailbox full" } }),
		);
		assert_eq!(p.status, Some(EmailStatus::Bounced));
		assert_eq!(p.event_type, Some(EventType::Bounced));
		assert!(p.failed_at);
		assert_eq!(
			p.error_message.as_deref(),
			Some("Mailbox full (no retry): Mailbox full")
		);
	}

	#[test]
	fn unknown_or_missing_types_change_nothing() {
		for value in [
			json!({ "type": "Whatever" }),
			json!({}),
			json!({ "type": 7 }),
			json!(null),
		] {
			let p = plan_for(value);
			assert_eq!((p.status, p.event_type), (None, None));
		}
	}

	#[test]
	fn email_failed_payload_shape() {
		let payload = EmailFailedPayload {
			organization_id: "org".into(),
			email_log_id: "eml".into(),
			error_message: "x".into(),
			timestamp: "t".into(),
		};
		assert_eq!(
			serde_json::to_value(payload).unwrap(),
			json!({ "organizationId": "org", "emailLogId": "eml", "errorMessage": "x", "timestamp": "t" })
		);
	}

	#[test]
	fn header_id_falls_back_to_meta_when_empty() {
		let e = KumomtaEvent(
			json!({ "headers": { "X-Email-Log-ID": "" }, "meta": { "X-Email-Log-ID": "eml_1" } }),
		);
		assert_eq!(header_email_log_id(&e).as_deref(), Some("eml_1"));
		assert_eq!(header_email_log_id(&KumomtaEvent(json!({}))), None);
	}
}
