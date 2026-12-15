//! SQL for the tracking routes (`email_log` lookup, `email_event` inserts,
//! the human-open check).

use serde_json::Value;
use sqlx::{PgPool, types::Json};

use crate::tracking::engagement::RawRequest;

/// `db.query.emailLog.findFirst({ where: eq(emailLog.id, id) })`, reduced
/// to what the routes read: `None` when there is no such log, else its
/// `organization_id`.
pub async fn email_log_organization(
	db: &PgPool,
	email_log_id: &str,
) -> sqlx::Result<Option<Option<String>>> {
	sqlx::query_scalar::<_, Option<String>>(
		"SELECT organization_id FROM email_log WHERE id = $1 LIMIT 1",
	)
	.bind(email_log_id)
	.fetch_optional(db)
	.await
}

/// Inserts an `opened` / `clicked` event with the raw request and the
/// parsed context; returns its id (`ev_<cuid2>`, drizzle's `$defaultFn`).
pub async fn insert_event(
	db: &PgPool,
	email_log_id: &str,
	event_type: &str,
	raw: &RawRequest,
	metadata: &Value,
) -> sqlx::Result<String> {
	sqlx::query_scalar::<_, String>(
		"INSERT INTO email_event (id, email_log_id, type, request_headers, client_ip, metadata) \
		 VALUES ($1, $2, $3::email_event_type, $4, $5, $6) RETURNING id",
	)
	.bind(format!("ev_{}", cuid2::create_id()))
	.bind(email_log_id)
	.bind(event_type)
	.bind(Json(&raw.request_headers))
	.bind(raw.client_ip.as_deref())
	.bind(Json(metadata))
	.fetch_one(db)
	.await
}

/// A human open already recorded for this email (machine opens, i.e.
/// Apple Mail Privacy Protection and scanners, don't count).
pub async fn has_human_open(db: &PgPool, email_log_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar::<_, String>(
		"SELECT id FROM email_event WHERE email_log_id = $1 AND type = 'opened' \
		 AND coalesce((metadata->>'machine')::boolean, false) = false LIMIT 1",
	)
	.bind(email_log_id)
	.fetch_optional(db)
	.await
	.map(|row| row.is_some())
}
