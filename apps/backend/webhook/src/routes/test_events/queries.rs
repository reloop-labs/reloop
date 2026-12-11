//! The one query only test events run: the webhook with its stored secret,
//! in a single round trip. The privilege lookups use `crate::db`.

use serde_json::Value;
use sqlx::PgPool;

/// The fields a test event needs from a live webhook of the organization.
#[derive(Debug, sqlx::FromRow)]
pub struct TestWebhookRow {
	pub url: String,
	/// As stored (`enc:...` or legacy plaintext).
	pub secret: String,
	pub custom_headers: Option<Value>,
}

pub async fn find_test_webhook(
	db: &PgPool,
	webhook_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<TestWebhookRow>> {
	sqlx::query_as::<_, TestWebhookRow>(
		"SELECT url, secret, custom_headers FROM webhook \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 LIMIT 1",
	)
	.bind(webhook_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}
