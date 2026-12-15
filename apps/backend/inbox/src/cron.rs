//! `cron/pending-outbound.cron.ts`: every 15 seconds, claim due
//! `pending_outbound_email` rows (`FOR UPDATE SKIP LOCKED`, `sending` rows
//! stuck for 5 minutes are retried), re-check the API key that queued each
//! one (`pending_send`), and send it through the mail service with the
//! internal secret (`mail_send`). Every replica runs it, as with Bun.

use anyhow::Context;
use serde_json::Value;
use tokio::task::JoinHandle;

use crate::{
	config::PENDING_OUTBOUND_CRON,
	mail_send::{SendFromInbox, proxy_send_to_mail_service},
	models::now_millis,
	pending_send::check_pending_send_authorization,
	state::AppState,
};

/// `pendingOutboundCron` (`name: "pending-outbound"`).
pub fn spawn(state: AppState) -> JoinHandle<()> {
	reloop_service::cron::spawn("pending-outbound", PENDING_OUTBOUND_CRON, move || {
		let state = state.clone();
		async move { flush_due_pending(&state).await }
	})
}

/// `ClaimedPending`. `payload` is the stored JSON (`PendingPayload`).
#[derive(Debug)]
struct ClaimedPending {
	id: String,
	organization_id: String,
	mailbox_id: String,
	payload: Value,
}

/// `claimDuePending`: atomically claim due rows so multiple inbox workers
/// cannot flush the same pending email (which previously created duplicate
/// `email_log` rows).
async fn claim_due_pending(state: &AppState, limit: i64) -> anyhow::Result<Vec<ClaimedPending>> {
	let rows: Vec<(String, String, String, Value)> = sqlx::query_as(
		"WITH due AS (
			SELECT id
			FROM pending_outbound_email
			WHERE
				(
					status = 'pending'
					AND send_at <= now()
				)
				OR (
					status = 'sending'
					AND updated_at < now() - interval '5 minutes'
				)
			ORDER BY send_at ASC
			LIMIT $1
			FOR UPDATE SKIP LOCKED
		)
		UPDATE pending_outbound_email AS p
		SET
			status = 'sending',
			updated_at = now(),
			error = null
		FROM due
		WHERE p.id = due.id
		RETURNING
			p.id,
			p.organization_id,
			p.mailbox_id,
			p.payload",
	)
	.bind(limit)
	.fetch_all(&state.db)
	.await
	.context("claim due pending outbound emails")?;

	rows.into_iter()
		.map(|(id, organization_id, mailbox_id, payload)| {
			// `typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload`
			let payload = match payload {
				Value::String(text) => {
					serde_json::from_str(&text).context("parse pending outbound payload")?
				}
				other => other,
			};
			Ok(ClaimedPending {
				id,
				organization_id,
				mailbox_id,
				payload,
			})
		})
		.collect()
}

/// `row.payload.<key>`: `undefined` for a missing key or a payload that is
/// not an object.
fn payload_field(payload: &Value, key: &str) -> Option<Value> {
	payload.get(key).cloned()
}

/// The `payload.<key>` string, or `None` (`undefined` / non-string).
fn payload_str(payload: &Value, key: &str) -> Option<String> {
	payload.get(key).and_then(Value::as_str).map(str::to_string)
}

/// One claimed row: check, send, record. `Err` is the message stored as the
/// row's `error` (`error.message`).
async fn flush_one(state: &AppState, row: &ClaimedPending) -> Result<FlushOutcome, String> {
	if row.payload.is_null() {
		// `row.payload.apiKeyId` on `null` threw a TypeError in Bun.
		return Err("null is not an object (evaluating 'row.payload.apiKeyId')".into());
	}
	let block_reason = check_pending_send_authorization(
		&state.db,
		&row.organization_id,
		&row.mailbox_id,
		payload_str(&row.payload, "apiKeyId").as_deref(),
	)
	.await
	.map_err(|e| e.to_string())?;
	if let Some(reason) = block_reason {
		return Ok(FlushOutcome::Blocked(reason));
	}

	let p = &row.payload;
	let params = SendFromInbox {
		mailbox_id: row.mailbox_id.clone(),
		organization_id: row.organization_id.clone(),
		user_id: payload_str(p, "userId"),
		api_key_id: payload_str(p, "apiKeyId"),
		to: payload_field(p, "to"),
		subject: payload_field(p, "subject"),
		text: payload_field(p, "text"),
		html: payload_field(p, "html"),
		cc: payload_field(p, "cc"),
		bcc: payload_field(p, "bcc"),
		attachments: payload_field(p, "attachments"),
		thread_id: payload_field(p, "threadId"),
		headers: payload_field(p, "headers"),
	};
	let result = proxy_send_to_mail_service(state, &params, "", None)
		.await
		.map_err(|e| e.message())?;
	if result.is_null() {
		return Err("null is not an object (evaluating 'result.messageId')".into());
	}
	// `result.messageId ?? result.id ?? null`
	let mail_message_id = [result.get("messageId"), result.get("id")]
		.into_iter()
		.flatten()
		.find(|v| !v.is_null())
		.map(|v| match v {
			Value::String(s) => s.clone(),
			other => other.to_string(),
		});
	Ok(FlushOutcome::Sent(mail_message_id))
}

enum FlushOutcome {
	Blocked(String),
	Sent(Option<String>),
}

/// One run: claim at most 50 due rows and send them. Failures of single
/// rows are stored on the row; a failed claim, or a failed write of a row's
/// outcome, ends the run with an error (the TS outer `catch`).
pub async fn flush_due_pending(state: &AppState) -> anyhow::Result<()> {
	let due = claim_due_pending(state, 50).await?;
	if due.is_empty() {
		return Ok(());
	}

	tracing::info!("[Cron] Flushing {} pending outbound email(s)", due.len());

	for row in &due {
		match flush_one(state, row).await {
			Ok(FlushOutcome::Blocked(reason)) => {
				tracing::warn!(
					id = %row.id,
					"[Cron] Not sending pending outbound {}: {reason}",
					row.id
				);
				// The TS `try` covered this write too: a failure here is
				// recorded through the `catch` below.
				if let Err(error) = mark(state, &row.id, "failed", Some(&reason), None).await {
					record_failure(state, &row.id, &error.to_string()).await?;
				}
			}
			Ok(FlushOutcome::Sent(mail_message_id)) => {
				if let Err(error) = mark(
					state,
					&row.id,
					"sent",
					None,
					Some(mail_message_id.as_deref()),
				)
				.await
				{
					record_failure(state, &row.id, &error.to_string()).await?;
				}
			}
			Err(message) => record_failure(state, &row.id, &message).await?,
		}
	}
	Ok(())
}

/// The per-row `catch`: log and store `status: "failed", error: message`.
async fn record_failure(state: &AppState, id: &str, message: &str) -> anyhow::Result<()> {
	tracing::error!(id, "[Cron] Failed to send pending outbound {id}: {message}");
	mark(state, id, "failed", Some(message), None)
		.await
		.context("record pending outbound failure")
}

/// `db.update(pendingOutboundEmail).set({...})` (drizzle's `$onUpdate` also
/// set `updated_at`). `mail_message_id` is only written when `Some` (the
/// `sent` update writes it, `null` included).
async fn mark(
	state: &AppState,
	id: &str,
	status: &'static str,
	error: Option<&str>,
	mail_message_id: Option<Option<&str>>,
) -> sqlx::Result<()> {
	match mail_message_id {
		Some(mail_message_id) => {
			sqlx::query(
				"UPDATE pending_outbound_email \
				 SET status = $2::pending_outbound_status, mail_message_id = $3, error = $4, updated_at = $5 \
				 WHERE id = $1",
			)
			.bind(id)
			.bind(status)
			.bind(mail_message_id)
			.bind(error)
			.bind(now_millis())
			.execute(&state.db)
			.await?;
		}
		None => {
			sqlx::query(
				"UPDATE pending_outbound_email \
				 SET status = $2::pending_outbound_status, error = $3, updated_at = $4 \
				 WHERE id = $1",
			)
			.bind(id)
			.bind(status)
			.bind(error)
			.bind(now_millis())
			.execute(&state.db)
			.await?;
		}
	}
	Ok(())
}
