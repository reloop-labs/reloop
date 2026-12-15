//! `@reloop/db/sender-gate`: is this organization / sending domain allowed
//! to send? Checked by every send path (mail API, SMTP log-incoming) before
//! content scanning, credits or KumoMTA. Two stops:
//!  - `organization.status` is suspended/deleted (admin block, whole org);
//!  - an active `org_sending_block` row for the sending domain (reputation
//!    auto-pause). Pauses are per domain; legacy rows without a domain still
//!    pause the whole org.

use chrono::{NaiveDateTime, Utc};
use sqlx::PgPool;

#[derive(Debug, Clone, PartialEq)]
pub struct DomainSendingBlock {
	/// Null for a legacy org-wide pause.
	pub domain_name: Option<String>,
	pub reason: String,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
	pub retry_after_seconds: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SenderBlock {
	/// `kind: "organization_status"`; `status` is `suspended` or `deleted`.
	OrganizationStatus { status: String },
	/// `kind: "sending_block"`.
	SendingBlock(DomainSendingBlock),
}

/// `Math.max(Math.ceil((expiresAt - now) / 1000), 1)`.
pub fn retry_after_seconds(expires_at: NaiveDateTime, now: NaiveDateTime) -> i64 {
	let millis = (expires_at - now).num_milliseconds();
	let seconds = if millis <= 0 {
		// Math.ceil of a non-positive number is never above 0.
		-((-millis) / 1000)
	} else {
		(millis + 999) / 1000
	};
	seconds.max(1)
}

/// `findDomainSendingBlock`: the active reputation pause covering this
/// sending domain, if any.
pub async fn find_domain_sending_block(
	db: &PgPool,
	organization_id: &str,
	domain_id: &str,
) -> sqlx::Result<Option<DomainSendingBlock>> {
	let now = Utc::now().naive_utc();
	let row: Option<(Option<String>, String, f32, f32, NaiveDateTime)> = sqlx::query_as(
		r#"SELECT d.domain, b.reason::text, b.bounce_rate, b.complaint_rate, b.expires_at
		FROM org_sending_block b
		LEFT JOIN domain d ON d.id = b.domain_id
		WHERE b.organization_id = $1
			AND (b.domain_id = $2 OR b.domain_id IS NULL)
			AND b.released_at IS NULL
			AND b.expires_at > $3
		LIMIT 1"#,
	)
	.bind(organization_id)
	.bind(domain_id)
	.bind(now)
	.fetch_optional(db)
	.await?;
	Ok(row.map(
		|(domain_name, reason, bounce_rate, complaint_rate, expires_at)| DomainSendingBlock {
			domain_name,
			reason,
			bounce_rate: f64::from(bounce_rate),
			complaint_rate: f64::from(complaint_rate),
			retry_after_seconds: retry_after_seconds(expires_at, Utc::now().naive_utc()),
		},
	))
}

/// `findSenderBlock`: org suspension always; the domain's reputation pause
/// only when `domain_id` is given (the mail API checks that later, once the
/// From domain resolves).
pub async fn find_sender_block(
	db: &PgPool,
	organization_id: &str,
	domain_id: Option<&str>,
) -> sqlx::Result<Option<SenderBlock>> {
	let status: Option<String> =
		sqlx::query_scalar("SELECT status::text FROM organization WHERE id = $1 LIMIT 1")
			.bind(organization_id)
			.fetch_optional(db)
			.await?;
	if let Some(status) = status
		&& status != "active"
	{
		return Ok(Some(SenderBlock::OrganizationStatus { status }));
	}
	let Some(domain_id) = domain_id else {
		return Ok(None);
	};
	Ok(find_domain_sending_block(db, organization_id, domain_id)
		.await?
		.map(SenderBlock::SendingBlock))
}

#[cfg(test)]
mod tests {
	use chrono::{Duration, NaiveDate};

	use super::*;

	#[test]
	fn retry_after_rounds_up_and_is_at_least_one() {
		let now = NaiveDate::from_ymd_opt(2026, 1, 1)
			.unwrap()
			.and_hms_opt(0, 0, 0)
			.unwrap();
		assert_eq!(
			retry_after_seconds(now + Duration::milliseconds(1500), now),
			2
		);
		assert_eq!(retry_after_seconds(now + Duration::seconds(60), now), 60);
		assert_eq!(retry_after_seconds(now + Duration::milliseconds(1), now), 1);
		assert_eq!(retry_after_seconds(now - Duration::seconds(5), now), 1);
	}
}
