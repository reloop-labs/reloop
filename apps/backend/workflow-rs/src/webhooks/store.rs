//! Every SQL query of webhook dispatch and delivery. Timestamps are written
//! from the app at millisecond precision in UTC, like drizzle's `new Date()`.

use chrono::{NaiveDateTime, SubsecRound, Utc};
use reloop_webhook_delivery::constants::WEBHOOK_DISABLE_AFTER_CONSECUTIVE_FAILURES;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};

pub fn now_ms() -> NaiveDateTime {
	Utc::now().naive_utc().trunc_subsecs(3)
}

pub fn new_id(prefix: &str) -> String {
	format!("{prefix}_{}", cuid2::create_id())
}

// ── Dispatch ─────────────────────────────────────────────────────────────

/// Inserts the `webhook_event`. With an idempotency key that already
/// exists, inserts nothing and returns `(existing id, false)`.
pub async fn insert_event(
	db: &PgPool,
	event_type: &str,
	payload: &Map<String, Value>,
	source: &str,
	idempotency_key: Option<&str>,
	organization_id: &str,
	user_id: Option<&str>,
) -> sqlx::Result<(String, bool)> {
	let id = new_id("whev");
	let inserted: Option<String> = sqlx::query_scalar(
		"INSERT INTO webhook_event (id, event, payload, source, idempotency_key, organization_id, user_id, created_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
		 ON CONFLICT (idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING \
		 RETURNING id",
	)
	.bind(&id)
	.bind(event_type)
	.bind(sqlx::types::Json(payload))
	.bind(source)
	.bind(idempotency_key)
	.bind(organization_id)
	.bind(user_id)
	.bind(now_ms())
	.fetch_optional(db)
	.await?;
	if let Some(id) = inserted {
		return Ok((id, true));
	}
	let existing: Option<String> =
		sqlx::query_scalar("SELECT id FROM webhook_event WHERE idempotency_key = $1")
			.bind(idempotency_key)
			.fetch_optional(db)
			.await?;
	existing
		.map(|id| (id, false))
		.ok_or(sqlx::Error::RowNotFound)
}

/// An active, live webhook of the organization subscribed to the event.
#[derive(Debug, Clone)]
pub struct SubscribedWebhook {
	pub id: String,
	pub url: String,
	pub rate_limit_enabled: bool,
	pub max_requests_per_minute: i32,
	pub max_retries: i32,
	pub filtering_options: Option<Value>,
}

pub async fn subscribed_webhooks(
	db: &PgPool,
	organization_id: &str,
	event_type: &str,
) -> sqlx::Result<Vec<SubscribedWebhook>> {
	let rows = sqlx::query(
		"SELECT w.id, w.url, w.rate_limit_enabled, w.max_requests_per_minute, w.max_retries, \
		 w.filtering_options \
		 FROM webhook w \
		 WHERE w.organization_id = $1 AND w.status = 'active' AND w.deleted_at IS NULL \
		 AND EXISTS (SELECT 1 FROM webhook_event_subscription s \
		   WHERE s.webhook_id = w.id AND s.event_id = $2 AND s.is_enabled) \
		 ORDER BY w.created_at, w.id",
	)
	.bind(organization_id)
	.bind(event_type)
	.fetch_all(db)
	.await?;
	rows.into_iter()
		.map(|row| {
			Ok(SubscribedWebhook {
				id: row.try_get("id")?,
				url: row.try_get("url")?,
				rate_limit_enabled: row.try_get("rate_limit_enabled")?,
				max_requests_per_minute: row.try_get("max_requests_per_minute")?,
				max_retries: row.try_get("max_retries")?,
				filtering_options: row.try_get("filtering_options")?,
			})
		})
		.collect()
}

pub struct NewDelivery<'a> {
	pub id: &'a str,
	pub webhook_id: &'a str,
	pub webhook_event_id: &'a str,
	pub event_type: &'a str,
	pub event_data: &'a Map<String, Value>,
	pub request_url: &'a str,
	pub max_attempts: i32,
	pub next_retry_at: Option<NaiveDateTime>,
}

pub async fn insert_delivery(db: &PgPool, delivery: NewDelivery<'_>) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO webhook_delivery (id, webhook_id, webhook_event_id, event_type, event_data, status, \
		 request_url, attempt_number, max_attempts, next_retry_at, created_at) \
		 VALUES ($1, $2, $3, $4, $5, 'pending', $6, 0, $7, $8, $9)",
	)
	.bind(delivery.id)
	.bind(delivery.webhook_id)
	.bind(delivery.webhook_event_id)
	.bind(delivery.event_type)
	.bind(sqlx::types::Json(delivery.event_data))
	.bind(delivery.request_url)
	.bind(delivery.max_attempts)
	.bind(delivery.next_retry_at)
	.bind(now_ms())
	.execute(db)
	.await?;
	Ok(())
}

// ── Ownership checks for bus events ──────────────────────────────────────

/// The organization that owns a row, `None` when the row is gone (or, for
/// API keys, has no organization).
pub async fn owner_of(
	db: &PgPool,
	table: OwnedTable,
	id: &str,
) -> sqlx::Result<Option<Option<String>>> {
	let sql = match table {
		OwnedTable::Contact => "SELECT organization_id FROM contact WHERE id = $1",
		OwnedTable::Group => "SELECT organization_id FROM \"group\" WHERE id = $1",
		OwnedTable::ApiKey => "SELECT organization_id FROM apikey WHERE id = $1",
		OwnedTable::Mailbox => "SELECT organization_id FROM mailbox WHERE id = $1",
	};
	sqlx::query_scalar::<_, Option<String>>(sql)
		.bind(id)
		.fetch_optional(db)
		.await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnedTable {
	Contact,
	Group,
	ApiKey,
	Mailbox,
}

impl OwnedTable {
	pub fn label(self) -> &'static str {
		match self {
			Self::Contact => "contact",
			Self::Group => "group",
			Self::ApiKey => "apikey",
			Self::Mailbox => "mailbox",
		}
	}
}

/// `domain` row for a domain event (soft-deleted rows included).
pub struct DomainRow {
	pub id: String,
	pub domain: String,
	pub status: Option<String>,
	pub organization_id: String,
}

pub async fn domain_row(db: &PgPool, domain_id: &str) -> sqlx::Result<Option<DomainRow>> {
	let row = sqlx::query(
		"SELECT id, domain, status::text AS status, organization_id FROM domain WHERE id = $1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(DomainRow {
			id: row.try_get("id")?,
			domain: row.try_get("domain")?,
			status: row.try_get("status")?,
			organization_id: row.try_get("organization_id")?,
		})
	})
	.transpose()
}

/// The `email_log` columns webhook data is built from.
pub struct EmailRow {
	pub id: String,
	pub organization_id: String,
	pub domain_id: String,
	pub from_email: String,
	pub to_emails: Value,
	pub subject: Option<String>,
	pub status: String,
}

pub async fn email_row(db: &PgPool, email_log_id: &str) -> sqlx::Result<Option<EmailRow>> {
	let row = sqlx::query(
		"SELECT id, organization_id, domain_id, from_email, to_emails, subject, status::text AS status \
		 FROM email_log WHERE id = $1",
	)
	.bind(email_log_id)
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(EmailRow {
			id: row.try_get("id")?,
			organization_id: row.try_get("organization_id")?,
			domain_id: row.try_get("domain_id")?,
			from_email: row.try_get("from_email")?,
			to_emails: row.try_get("to_emails")?,
			subject: row.try_get("subject")?,
			status: row.try_get("status")?,
		})
	})
	.transpose()
}

// ── Delivery ─────────────────────────────────────────────────────────────

/// A delivery with its webhook and event, as the worker needs them.
#[derive(Debug, Clone)]
pub struct DeliveryRow {
	pub id: String,
	pub status: String,
	pub webhook_event_id: Option<String>,
	pub event_type: String,
	pub event_data: Value,
	pub created_at: NaiveDateTime,
	/// From the event, only when it belongs to the webhook's organization.
	pub event_created_at: Option<NaiveDateTime>,
	pub event_source: Option<String>,
	pub webhook: Option<DeliveryWebhook>,
}

#[derive(Debug, Clone)]
pub struct DeliveryWebhook {
	pub id: String,
	pub url: String,
	/// Stored (encrypted) form. Never log it.
	pub secret: String,
	pub status: String,
	pub custom_headers: Option<Value>,
	pub deleted: bool,
}

pub async fn delivery(db: &PgPool, delivery_id: &str) -> sqlx::Result<Option<DeliveryRow>> {
	let row = sqlx::query(
		"SELECT d.id, d.status::text AS status, d.webhook_event_id, d.event_type, d.event_data, d.created_at, \
		 e.created_at AS event_created_at, e.source AS event_source, \
		 w.id AS webhook_id, w.url, w.secret, w.status::text AS webhook_status, w.custom_headers, \
		 (w.deleted_at IS NOT NULL) AS webhook_deleted \
		 FROM webhook_delivery d \
		 LEFT JOIN webhook w ON w.id = d.webhook_id \
		 LEFT JOIN webhook_event e ON e.id = d.webhook_event_id AND e.organization_id = w.organization_id \
		 WHERE d.id = $1",
	)
	.bind(delivery_id)
	.fetch_optional(db)
	.await?;
	let Some(row) = row else { return Ok(None) };
	let webhook_id: Option<String> = row.try_get("webhook_id")?;
	let webhook = match webhook_id {
		Some(id) => Some(DeliveryWebhook {
			id,
			url: row.try_get("url")?,
			secret: row.try_get("secret")?,
			status: row.try_get("webhook_status")?,
			custom_headers: row.try_get("custom_headers")?,
			deleted: row.try_get("webhook_deleted")?,
		}),
		None => None,
	};
	Ok(Some(DeliveryRow {
		id: row.try_get("id")?,
		status: row.try_get("status")?,
		webhook_event_id: row.try_get("webhook_event_id")?,
		event_type: row.try_get("event_type")?,
		event_data: row.try_get("event_data")?,
		created_at: row.try_get("created_at")?,
		event_created_at: row.try_get("event_created_at")?,
		event_source: row.try_get("event_source")?,
		webhook,
	}))
}

/// Fails a delivery that is not attempted (endpoint deleted or inactive,
/// secret unreadable). `next_retry_at` is cleared.
pub async fn fail_unattempted(
	db: &PgPool,
	delivery_id: &str,
	attempt_number: i32,
	message: &str,
) -> sqlx::Result<()> {
	let now = now_ms();
	sqlx::query(
		"UPDATE webhook_delivery SET status = 'failed', error_message = $2, completed_at = $3, \
		 attempt_number = $4, last_attempt_at = $3, next_retry_at = NULL WHERE id = $1",
	)
	.bind(delivery_id)
	.bind(message)
	.bind(now)
	.bind(attempt_number)
	.execute(db)
	.await?;
	Ok(())
}

/// What one attempt did, for the delivery row and its attempt row.
#[derive(Debug, Clone)]
pub struct AttemptRecord<'a> {
	pub delivery_id: &'a str,
	/// `success`, `failed` or `retrying` (the delivery's new status).
	pub status: &'a str,
	pub attempt_number: i32,
	pub request_url: &'a str,
	pub request_headers: &'a Map<String, Value>,
	pub request_body: &'a Value,
	pub response_status: Option<i32>,
	pub response_body: Option<&'a str>,
	pub response_headers: Option<&'a Map<String, Value>>,
	pub duration_ms: i32,
	pub error_message: Option<&'a str>,
	pub next_retry_at: Option<NaiveDateTime>,
	/// Whether the attempt itself succeeded (the attempt row's status).
	pub succeeded: bool,
}

/// Updates the delivery and appends its attempt row, in one transaction.
pub async fn record_attempt(db: &PgPool, attempt: AttemptRecord<'_>) -> sqlx::Result<()> {
	let now = now_ms();
	let terminal = matches!(attempt.status, "success" | "failed");
	let mut tx = db.begin().await?;
	sqlx::query(
		"UPDATE webhook_delivery SET status = $2::webhook_delivery_status, attempt_number = $3, \
		 response_status = $4, response_body = $5, response_headers = $6, request_url = $7, \
		 request_headers = $8, request_body = $9, duration_ms = $10, completed_at = $11, \
		 last_attempt_at = $12, next_retry_at = $13, error_message = $14 WHERE id = $1",
	)
	.bind(attempt.delivery_id)
	.bind(attempt.status)
	.bind(attempt.attempt_number)
	.bind(attempt.response_status)
	.bind(attempt.response_body)
	.bind(attempt.response_headers.map(sqlx::types::Json))
	.bind(attempt.request_url)
	.bind(sqlx::types::Json(attempt.request_headers))
	.bind(sqlx::types::Json(attempt.request_body))
	.bind(attempt.duration_ms)
	.bind(terminal.then_some(now))
	.bind(now)
	.bind(attempt.next_retry_at)
	.bind(attempt.error_message)
	.execute(&mut *tx)
	.await?;
	insert_attempt_row(
		&mut *tx,
		attempt.delivery_id,
		attempt.attempt_number,
		attempt.succeeded,
		attempt.response_status,
		attempt.response_body,
		attempt.response_headers,
		attempt.duration_ms,
		attempt.error_message,
		now,
	)
	.await?;
	tx.commit().await
}

/// One `webhook_delivery_attempt` row.
#[allow(clippy::too_many_arguments)]
pub async fn insert_attempt_row<'c>(
	executor: impl sqlx::PgExecutor<'c>,
	delivery_id: &str,
	attempt_number: i32,
	succeeded: bool,
	response_status: Option<i32>,
	response_body: Option<&str>,
	response_headers: Option<&Map<String, Value>>,
	duration_ms: i32,
	error_message: Option<&str>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO webhook_delivery_attempt (id, webhook_delivery_id, attempt_number, status, \
		 response_status, response_body, response_headers, duration_ms, error_message, created_at) \
		 VALUES ($1, $2, $3, $4::webhook_delivery_status, $5, $6, $7, $8, $9, $10)",
	)
	.bind(new_id("whda"))
	.bind(delivery_id)
	.bind(attempt_number)
	.bind(if succeeded { "success" } else { "failed" })
	.bind(response_status)
	.bind(response_body)
	.bind(response_headers.map(sqlx::types::Json))
	.bind(duration_ms)
	.bind(error_message)
	.bind(now)
	.execute(executor)
	.await?;
	Ok(())
}

/// [`fail_unattempted`] plus its failed attempt row (undecryptable secret).
pub async fn fail_undecryptable(
	db: &PgPool,
	delivery_id: &str,
	attempt_number: i32,
	message: &str,
) -> sqlx::Result<()> {
	let now = now_ms();
	let mut tx = db.begin().await?;
	sqlx::query(
		"UPDATE webhook_delivery SET status = 'failed', attempt_number = $2, error_message = $3, \
		 completed_at = $4, last_attempt_at = $4, next_retry_at = NULL WHERE id = $1",
	)
	.bind(delivery_id)
	.bind(attempt_number)
	.bind(message)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	insert_attempt_row(
		&mut *tx,
		delivery_id,
		attempt_number,
		false,
		None,
		None,
		None,
		0,
		Some(message),
		now,
	)
	.await?;
	tx.commit().await
}

/// What [`record_terminal_outcome`] did to the webhook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOutcome {
	pub consecutive_failures: i32,
	/// True when this outcome disabled the endpoint (status `failed`).
	pub disabled: bool,
}

/// `recordTerminalWebhookOutcome`: counts a delivery's final outcome and,
/// at [`WEBHOOK_DISABLE_AFTER_CONSECUTIVE_FAILURES`] consecutive terminal
/// failures, disables the endpoint (`status = 'failed'`). One statement, so
/// concurrent deliveries can't lose an increment or race the threshold.
/// Only an `active` webhook is flipped; one the owner paused meanwhile stays
/// paused.
pub async fn record_terminal_outcome(
	db: &PgPool,
	webhook_id: &str,
	succeeded: bool,
) -> sqlx::Result<Option<TerminalOutcome>> {
	let row = sqlx::query(
		"WITH prev AS (SELECT status FROM webhook WHERE id = $1 FOR UPDATE) \
		 UPDATE webhook w SET \
		   success_count = w.success_count + CASE WHEN $2 THEN 1 ELSE 0 END, \
		   failure_count = w.failure_count + CASE WHEN $2 THEN 0 ELSE 1 END, \
		   consecutive_failures = CASE WHEN $2 THEN 0 ELSE w.consecutive_failures + 1 END, \
		   status = CASE WHEN NOT $2 AND w.consecutive_failures + 1 >= $3 AND w.status = 'active' \
		     THEN 'failed'::webhook_status ELSE w.status END, \
		   last_triggered_at = $4, updated_at = $4 \
		 FROM prev WHERE w.id = $1 \
		 RETURNING w.consecutive_failures, (prev.status = 'active' AND w.status = 'failed') AS disabled",
	)
	.bind(webhook_id)
	.bind(succeeded)
	.bind(WEBHOOK_DISABLE_AFTER_CONSECUTIVE_FAILURES as i32)
	.bind(now_ms())
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(TerminalOutcome {
			consecutive_failures: row.try_get("consecutive_failures")?,
			disabled: row.try_get("disabled")?,
		})
	})
	.transpose()
}

/// An intermediate failure only touches `last_triggered_at`.
pub async fn touch_webhook(db: &PgPool, webhook_id: &str) -> sqlx::Result<()> {
	let now = now_ms();
	sqlx::query("UPDATE webhook SET last_triggered_at = $2, updated_at = $2 WHERE id = $1")
		.bind(webhook_id)
		.bind(now)
		.execute(db)
		.await?;
	Ok(())
}

// ── Enqueue requests and the sweeper ─────────────────────────────────────

/// The row fields that decide whether a delivery may be queued.
#[derive(Debug, Clone)]
pub struct EnqueueRow {
	pub status: String,
	pub attempt_number: i32,
	pub max_attempts: i32,
	pub next_retry_at: Option<NaiveDateTime>,
	pub webhook_deleted: bool,
}

pub async fn enqueue_row(db: &PgPool, delivery_id: &str) -> sqlx::Result<Option<EnqueueRow>> {
	let row = sqlx::query(
		"SELECT d.status::text AS status, d.attempt_number, d.max_attempts, d.next_retry_at, \
		 (w.deleted_at IS NOT NULL) AS webhook_deleted \
		 FROM webhook_delivery d JOIN webhook w ON w.id = d.webhook_id WHERE d.id = $1 LIMIT 1",
	)
	.bind(delivery_id)
	.fetch_optional(db)
	.await?;
	row.map(|row| {
		Ok(EnqueueRow {
			status: row.try_get("status")?,
			attempt_number: row.try_get("attempt_number")?,
			max_attempts: row.try_get("max_attempts")?,
			next_retry_at: row.try_get("next_retry_at")?,
			webhook_deleted: row.try_get("webhook_deleted")?,
		})
	})
	.transpose()
}

#[derive(Debug, Clone)]
pub struct SweepRow {
	pub id: String,
	pub max_attempts: i32,
	pub created_at: NaiveDateTime,
}

/// Never-attempted `pending` rows of live webhooks created strictly between
/// `created_after` and `created_before`, due at `now`, oldest first.
pub async fn sweep_candidates(
	db: &PgPool,
	created_after: NaiveDateTime,
	created_before: NaiveDateTime,
	now: NaiveDateTime,
	limit: i64,
	organization_id: Option<&str>,
) -> sqlx::Result<Vec<SweepRow>> {
	let rows = sqlx::query(
		"SELECT d.id, d.max_attempts, d.created_at FROM webhook_delivery d \
		 JOIN webhook w ON w.id = d.webhook_id \
		 WHERE d.status = 'pending' AND d.attempt_number = 0 \
		 AND d.created_at < $1 AND d.created_at > $2 \
		 AND (d.next_retry_at IS NULL OR d.next_retry_at <= $3) \
		 AND w.deleted_at IS NULL \
		 AND ($5::text IS NULL OR w.organization_id = $5) \
		 ORDER BY d.created_at ASC LIMIT $4",
	)
	.bind(created_before)
	.bind(created_after)
	.bind(now)
	.bind(limit)
	.bind(organization_id)
	.fetch_all(db)
	.await?;
	rows.into_iter()
		.map(|row| {
			Ok(SweepRow {
				id: row.try_get("id")?,
				max_attempts: row.try_get("max_attempts")?,
				created_at: row.try_get("created_at")?,
			})
		})
		.collect()
}
