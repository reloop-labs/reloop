//! Every SQL query the webhook CRUD routes run. Organization scoping is in
//! each `WHERE`; callers never filter rows after the fact.

use std::collections::HashMap;

use chrono::{NaiveDateTime, SubsecRound, Utc};
use reloop_service::pagination::CursorPosition;
use sqlx::{PgPool, Postgres, QueryBuilder, Transaction};

use crate::models::{AttemptRow, DeliveryRow, ReplaySource, WebhookChanges, WebhookRow};

/// Like `new Date()` stored by drizzle: UTC, millisecond precision.
pub fn now_ms() -> NaiveDateTime {
	Utc::now().naive_utc().trunc_subsecs(3)
}

const WEBHOOK_COLUMNS: &str = "w.id, w.name, w.url, w.status::text AS status, w.custom_headers, \
	w.rate_limit_enabled, w.max_requests_per_minute, w.max_retries, w.retry_backoff_multiplier, \
	w.filtering_options, w.last_triggered_at, w.success_count, w.failure_count, \
	w.consecutive_failures, w.created_at, w.updated_at, \
	u.id AS creator_id, u.name AS creator_name, u.email AS creator_email, u.image AS creator_image \
	FROM webhook w LEFT JOIN \"user\" u ON u.id = w.user_id";

/// A live (not deleted) webhook of the organization.
pub async fn get_webhook(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<WebhookRow>> {
	sqlx::query_as::<_, WebhookRow>(&format!(
		"SELECT {WEBHOOK_COLUMNS} WHERE w.id = $1 AND w.organization_id = $2 AND w.deleted_at IS NULL"
	))
	.bind(webhook_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Enabled subscriptions per webhook, in insertion (physical) order like
/// drizzle's relational query.
pub async fn load_events(
	db: &PgPool,
	webhook_ids: &[String],
) -> sqlx::Result<HashMap<String, Vec<String>>> {
	let mut by_webhook: HashMap<String, Vec<String>> = HashMap::new();
	if webhook_ids.is_empty() {
		return Ok(by_webhook);
	}
	let rows: Vec<(String, String)> = sqlx::query_as(
		"SELECT webhook_id, event_id FROM webhook_event_subscription \
		 WHERE webhook_id = ANY($1) AND is_enabled = true ORDER BY ctid",
	)
	.bind(webhook_ids)
	.fetch_all(db)
	.await?;
	for (webhook_id, event_id) in rows {
		by_webhook.entry(webhook_id).or_default().push(event_id);
	}
	Ok(by_webhook)
}

pub async fn count_webhooks(
	db: &PgPool,
	organization_id: &str,
	status: Option<&str>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM webhook WHERE organization_id = $1 AND deleted_at IS NULL \
		 AND ($2::text IS NULL OR status::text = $2)",
	)
	.bind(organization_id)
	.bind(status)
	.fetch_one(db)
	.await
}

/// One page, newest first by `(created_at ms, id)`.
pub async fn list_webhooks(
	db: &PgPool,
	organization_id: &str,
	status: Option<&str>,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<WebhookRow>> {
	let mut query = QueryBuilder::<Postgres>::new(format!(
		"SELECT {WEBHOOK_COLUMNS} WHERE w.deleted_at IS NULL AND w.organization_id = "
	));
	query.push_bind(organization_id);
	if let Some(status) = status {
		query.push(" AND w.status::text = ").push_bind(status);
	}
	if let Some(after) = after {
		query
			.push(" AND (date_trunc('milliseconds', w.created_at), w.id) < (")
			.push_bind(after.created_at)
			.push(", ")
			.push_bind(&after.id)
			.push(")");
	}
	query
		.push(" ORDER BY date_trunc('milliseconds', w.created_at) DESC, w.id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	query.build_query_as().fetch_all(db).await
}

/// `(webhook_id, YYYY-MM-DD, successes, failures)` since `since` (UTC).
/// Pending deliveries count as neither.
pub async fn delivery_health(
	db: &PgPool,
	webhook_ids: &[String],
	since: NaiveDateTime,
) -> sqlx::Result<Vec<(String, String, i64, i64)>> {
	if webhook_ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(
		"SELECT webhook_id, to_char(created_at, 'YYYY-MM-DD') AS day, \
		 count(*) FILTER (WHERE status = 'success') AS successes, \
		 count(*) FILTER (WHERE status IN ('failed', 'retrying')) AS failures \
		 FROM webhook_delivery WHERE webhook_id = ANY($1) AND created_at >= $2 \
		 GROUP BY webhook_id, day",
	)
	.bind(webhook_ids)
	.bind(since)
	.fetch_all(db)
	.await
}

/// Another live webhook of the organization already has `name`.
pub async fn name_taken(
	db: &PgPool,
	organization_id: &str,
	name: &str,
	except_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM webhook WHERE name = $1 AND organization_id = $2 \
		 AND id <> $3 AND deleted_at IS NULL)",
	)
	.bind(name)
	.bind(organization_id)
	.bind(except_id)
	.fetch_one(db)
	.await
}

pub struct NewWebhook<'a> {
	pub id: &'a str,
	pub name: &'a str,
	pub url: &'a str,
	pub encrypted_secret: &'a str,
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub events: &'a [String],
}

/// Inserts the webhook and its subscriptions in one transaction (TS ran two
/// separate statements, so a failure could leave a webhook with no events).
pub async fn create_webhook(db: &PgPool, new: &NewWebhook<'_>) -> sqlx::Result<()> {
	let now = now_ms();
	let mut tx = db.begin().await?;
	sqlx::query(
		"INSERT INTO webhook (id, name, url, secret, organization_id, user_id, status, \
		 custom_headers, rate_limit_enabled, max_requests_per_minute, max_retries, \
		 retry_backoff_multiplier, filtering_options, created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, 'active', NULL, true, 60, 7, 2, NULL, $7, $7)",
	)
	.bind(new.id)
	.bind(new.name)
	.bind(new.url)
	.bind(new.encrypted_secret)
	.bind(new.organization_id)
	.bind(new.user_id)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	insert_subscriptions(&mut tx, new.id, new.events).await?;
	tx.commit().await
}

async fn insert_subscriptions(
	tx: &mut Transaction<'_, Postgres>,
	webhook_id: &str,
	events: &[String],
) -> sqlx::Result<()> {
	if events.is_empty() {
		return Ok(());
	}
	let now = now_ms();
	let mut query = QueryBuilder::<Postgres>::new(
		"INSERT INTO webhook_event_subscription (id, webhook_id, event_id, is_enabled, created_at, updated_at) ",
	);
	query.push_values(events, |mut values, event| {
		values
			.push_bind(format!("whsub_{}", cuid2::create_id()))
			.push_bind(webhook_id)
			.push_bind(event)
			.push_bind(true)
			.push_bind(now)
			.push_bind(now);
	});
	query.build().execute(&mut **tx).await?;
	Ok(())
}

/// Applies `changes` and, when given, replaces the subscriptions, in one
/// transaction. `false` when no live webhook matched.
pub async fn update_webhook(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
	changes: &WebhookChanges,
) -> sqlx::Result<bool> {
	let mut tx = db.begin().await?;
	let mut query = QueryBuilder::<Postgres>::new("UPDATE webhook SET updated_at = ");
	query.push_bind(now_ms());
	fn set<'a, T>(query: &mut QueryBuilder<'a, Postgres>, column: &str, value: Option<T>)
	where
		T: 'a + sqlx::Encode<'a, Postgres> + sqlx::Type<Postgres> + Send,
	{
		if let Some(value) = value {
			query.push(format!(", {column} = ")).push_bind(value);
		}
	}
	set(&mut query, "name", changes.name.clone());
	set(&mut query, "url", changes.url.clone());
	set(&mut query, "secret", changes.secret.clone());
	if let Some(status) = &changes.status {
		query
			.push(", status = ")
			.push_bind(status.clone())
			.push("::webhook_status");
	}
	set(&mut query, "custom_headers", changes.custom_headers.clone());
	set(&mut query, "rate_limit_enabled", changes.rate_limit_enabled);
	set(
		&mut query,
		"max_requests_per_minute",
		changes.max_requests_per_minute,
	);
	set(&mut query, "max_retries", changes.max_retries);
	set(
		&mut query,
		"retry_backoff_multiplier",
		changes.retry_backoff_multiplier,
	);
	set(
		&mut query,
		"filtering_options",
		changes.filtering_options.clone(),
	);
	query
		.push(" WHERE id = ")
		.push_bind(webhook_id)
		.push(" AND organization_id = ")
		.push_bind(organization_id)
		.push(" AND deleted_at IS NULL");
	let updated = query.build().execute(&mut *tx).await?.rows_affected() > 0;
	if !updated {
		return Ok(false);
	}
	if let Some(events) = &changes.events {
		sqlx::query("DELETE FROM webhook_event_subscription WHERE webhook_id = $1")
			.bind(webhook_id)
			.execute(&mut *tx)
			.await?;
		insert_subscriptions(&mut tx, webhook_id, events).await?;
	}
	tx.commit().await?;
	Ok(true)
}

/// Soft delete. `false` when no live webhook matched.
pub async fn soft_delete_webhook(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	let now = now_ms();
	let result = sqlx::query(
		"UPDATE webhook SET deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(webhook_id)
	.bind(organization_id)
	.bind(now)
	.execute(db)
	.await?;
	Ok(result.rows_affected() > 0)
}

/// The stored (encrypted) secret of a live webhook.
pub async fn stored_secret(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT secret FROM webhook WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(webhook_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Replaces the secret of a live webhook. `false` when none matched.
pub async fn replace_secret(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
	encrypted_secret: &str,
) -> sqlx::Result<bool> {
	let result = sqlx::query(
		"UPDATE webhook SET secret = $3, updated_at = $4 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(webhook_id)
	.bind(organization_id)
	.bind(encrypted_secret)
	.bind(now_ms())
	.execute(db)
	.await?;
	Ok(result.rows_affected() > 0)
}

/// Whether the webhook belongs to the organization. Like TS, deleted
/// webhooks still count, so their delivery history stays readable.
pub async fn webhook_in_organization(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM webhook WHERE id = $1 AND organization_id = $2)",
	)
	.bind(webhook_id)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

const DELIVERY_COLUMNS: &str = "id, webhook_id, webhook_event_id, replay_of_delivery_id, event_type, \
	event_data, status::text AS status, request_url, request_headers, request_body, response_status, \
	response_body, response_headers, attempt_number, max_attempts, next_retry_at, last_attempt_at, \
	error_message, error_details, completed_at, duration_ms, created_at FROM webhook_delivery";

pub async fn count_root_deliveries(
	db: &PgPool,
	webhook_id: &str,
	status: Option<&str>,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*) FROM webhook_delivery WHERE webhook_id = $1 \
		 AND replay_of_delivery_id IS NULL AND ($2::text IS NULL OR status::text = $2)",
	)
	.bind(webhook_id)
	.bind(status)
	.fetch_one(db)
	.await
}

/// Root deliveries (not replays), newest first.
pub async fn list_root_deliveries(
	db: &PgPool,
	webhook_id: &str,
	status: Option<&str>,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<DeliveryRow>> {
	let mut query = QueryBuilder::<Postgres>::new(format!(
		"SELECT {DELIVERY_COLUMNS} WHERE replay_of_delivery_id IS NULL AND webhook_id = "
	));
	query.push_bind(webhook_id);
	if let Some(status) = status {
		query.push(" AND status::text = ").push_bind(status);
	}
	if let Some(after) = after {
		query
			.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(after.created_at)
			.push(", ")
			.push_bind(&after.id)
			.push(")");
	}
	query
		.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	query.build_query_as().fetch_all(db).await
}

/// Manual replays of `root_ids`, newest first.
pub async fn list_replays(
	db: &PgPool,
	webhook_id: &str,
	root_ids: &[String],
) -> sqlx::Result<Vec<DeliveryRow>> {
	if root_ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(&format!(
		"SELECT {DELIVERY_COLUMNS} WHERE webhook_id = $1 AND replay_of_delivery_id = ANY($2) \
		 ORDER BY created_at DESC"
	))
	.bind(webhook_id)
	.bind(root_ids)
	.fetch_all(db)
	.await
}

/// Attempts of `delivery_ids`, newest first.
pub async fn list_attempts(db: &PgPool, delivery_ids: &[String]) -> sqlx::Result<Vec<AttemptRow>> {
	if delivery_ids.is_empty() {
		return Ok(Vec::new());
	}
	sqlx::query_as(
		"SELECT id, webhook_delivery_id, attempt_number, status::text AS status, response_status, \
		 response_body, response_headers, duration_ms, error_message, created_at \
		 FROM webhook_delivery_attempt WHERE webhook_delivery_id = ANY($1) ORDER BY created_at DESC",
	)
	.bind(delivery_ids)
	.fetch_all(db)
	.await
}

/// The delivery to replay, scoped to the organization. Missing when the
/// delivery does not exist or belongs to another organization.
pub async fn replay_source(
	db: &PgPool,
	delivery_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ReplaySource>> {
	sqlx::query_as(
		"SELECT d.id, d.webhook_id, d.webhook_event_id, d.event_type, d.event_data, \
		 w.status::text AS webhook_status, w.url AS webhook_url, \
		 w.max_retries AS webhook_max_retries, (w.deleted_at IS NOT NULL) AS webhook_deleted \
		 FROM webhook_delivery d INNER JOIN webhook w ON w.id = d.webhook_id \
		 WHERE d.id = $1 AND w.organization_id = $2",
	)
	.bind(delivery_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// A pending replay row, never attempted, for the worker to pick up.
pub async fn insert_replay(
	db: &PgPool,
	new_delivery_id: &str,
	source: &ReplaySource,
	max_attempts: i32,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO webhook_delivery (id, webhook_id, webhook_event_id, replay_of_delivery_id, \
		 event_type, event_data, status, request_url, attempt_number, max_attempts) \
		 VALUES ($1, $2, $3, $4, $5, $6, 'pending', $7, 0, $8)",
	)
	.bind(new_delivery_id)
	.bind(&source.webhook_id)
	.bind(&source.webhook_event_id)
	.bind(&source.id)
	.bind(&source.event_type)
	.bind(&source.event_data)
	.bind(&source.webhook_url)
	.bind(max_attempts)
	.execute(db)
	.await?;
	Ok(())
}

/// The caller's role string in the organization (`"member,admin"` style).
pub async fn member_role(
	db: &PgPool,
	user_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"SELECT role FROM member WHERE user_id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(user_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Whether the key has address restrictions (`loadApiKeyScope().restricted`).
pub async fn api_key_restricted(db: &PgPool, api_key_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM api_key_scope \
		 INNER JOIN domain ON domain.id = api_key_scope.domain_id \
		 WHERE api_key_scope.api_key_id = $1)",
	)
	.bind(api_key_id)
	.fetch_one(db)
	.await
}
