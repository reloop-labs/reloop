//! Recipient state transitions (`lib/campaign/claim.ts`). Every write is
//! conditional on the current status, so two workers (a lease that expired
//! mid-batch, a resume racing a batch) and a cancel can never both act on
//! one recipient. Counter updates ride in the same statement as the
//! transition (a CTE), so a crash can't leave `sent_count` and the rows
//! disagreeing, and a transition that lost the race counts nothing.
//!
//! ```text
//!   pending ──claim──▶ sending ──finish──▶ sent | failed
//!      ▲                  │
//!      └──release─────────┘ (429/402/unreachable: mail refused before sending)
//! ```

use std::time::Duration;

use chrono::{NaiveDateTime, Utc};
use sqlx::PgPool;

use super::{audience::SkipReason, mail::MAIL_SEND_TIMEOUT};

/// A row stays `sending` only while one HTTP call to mail is in flight,
/// which is capped at [`MAIL_SEND_TIMEOUT`]. Anything older was left behind
/// by a crashed worker. Even then a resend is safe: it carries the same
/// Idempotency-Key, so mail replays the original send.
pub const SENDING_STALE: Duration = {
	let five_calls = MAIL_SEND_TIMEOUT.as_secs() * 5;
	Duration::from_secs(if five_calls > 600 { five_calls } else { 600 })
};

/// Longest error text stored on a recipient or campaign.
const MAX_ERROR_LEN: usize = 1000;

/// Same key for every attempt at one recipient; mail dedupes per org.
pub fn idempotency_key(campaign_id: &str, recipient_id: &str) -> String {
	format!("campaign:{campaign_id}:{recipient_id}")
}

/// Timestamps are written with millisecond precision, like `new Date()`.
pub fn now() -> NaiveDateTime {
	let now = Utc::now().naive_utc();
	now - chrono::Duration::nanoseconds(i64::from(
		now.and_utc().timestamp_subsec_nanos() % 1_000_000,
	))
}

fn stale_cutoff(now: NaiveDateTime) -> NaiveDateTime {
	now - chrono::Duration::from_std(SENDING_STALE).expect("small duration")
}

pub fn truncate_error(message: &str) -> String {
	if message.len() <= MAX_ERROR_LEN {
		return message.to_string();
	}
	let mut end = MAX_ERROR_LEN;
	while !message.is_char_boundary(end) {
		end -= 1;
	}
	message[..end].to_string()
}

/// pending → sending, only while the campaign itself is still `sending`
/// and not deleted. `false` means another worker claimed it, cancel skipped
/// it, or the campaign stopped: the caller must not send.
pub async fn claim(db: &PgPool, recipient_id: &str) -> sqlx::Result<bool> {
	let row = sqlx::query(
		"UPDATE campaign_recipient r SET status = 'sending', updated_at = $2
		 WHERE r.id = $1 AND r.status = 'pending'
		   AND EXISTS (
			 SELECT 1 FROM campaign c
			 WHERE c.id = r.campaign_id AND c.organization_id = r.organization_id
			   AND c.status = 'sending' AND c.deleted_at IS NULL
		   )
		 RETURNING r.id",
	)
	.bind(recipient_id)
	.bind(now())
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// sending → sent, `sent_count + 1` and `last_error` cleared (a send went
/// through, so an earlier quota/rate-limit pause is over). `email_log_id`
/// is only linked when that log belongs to the campaign's organization (and
/// exists, so a dangling id can't fail the FK and strand the row).
/// `false` when the row was no longer ours.
pub async fn finish_sent(
	db: &PgPool,
	recipient_id: &str,
	email_log_id: Option<&str>,
) -> sqlx::Result<bool> {
	let row = sqlx::query(
		"WITH done AS (
			UPDATE campaign_recipient r SET status = 'sent', updated_at = $3,
			  email_log_id = (SELECT l.id FROM email_log l WHERE l.id = $2 AND l.organization_id = r.organization_id)
			WHERE r.id = $1 AND r.status = 'sending'
			RETURNING r.campaign_id
		 )
		 UPDATE campaign SET sent_count = sent_count + 1, last_error = NULL, updated_at = $3
		 WHERE id IN (SELECT campaign_id FROM done)
		 RETURNING id",
	)
	.bind(recipient_id)
	.bind(email_log_id)
	.bind(now())
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// sending → failed, `failed_count + 1`, `last_error` set.
pub async fn finish_failed(db: &PgPool, recipient_id: &str, error: &str) -> sqlx::Result<bool> {
	let error = truncate_error(error);
	let row = sqlx::query(
		"WITH done AS (
			UPDATE campaign_recipient SET status = 'failed', error = $2, updated_at = $3
			WHERE id = $1 AND status = 'sending'
			RETURNING campaign_id
		 )
		 UPDATE campaign SET failed_count = failed_count + 1, last_error = $2, updated_at = $3
		 WHERE id IN (SELECT campaign_id FROM done)
		 RETURNING id",
	)
	.bind(recipient_id)
	.bind(&error)
	.bind(now())
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// sending → pending when mail refused before sending (rate limit, quota,
/// unreachable). Records the reason on the campaign either way.
pub async fn release(db: &PgPool, recipient_id: &str, error: &str) -> sqlx::Result<()> {
	let error = truncate_error(error);
	sqlx::query(
		"WITH released AS (
			UPDATE campaign_recipient SET status = 'pending', error = $2, updated_at = $3
			WHERE id = $1 AND status = 'sending'
			RETURNING campaign_id
		 )
		 UPDATE campaign SET last_error = $2, updated_at = $3
		 WHERE id = (SELECT campaign_id FROM campaign_recipient WHERE id = $1)",
	)
	.bind(recipient_id)
	.bind(&error)
	.bind(now())
	.execute(db)
	.await?;
	Ok(())
}

/// pending → skipped (send-time suppression / unsubscribe / left the list),
/// `skipped_count + 1`. `false` when the row was not pending any more.
pub async fn skip_pending(
	db: &PgPool,
	recipient_id: &str,
	reason: SkipReason,
) -> sqlx::Result<bool> {
	let row = sqlx::query(
		"WITH skipped AS (
			UPDATE campaign_recipient
			SET status = 'skipped', skip_reason = $2::campaign_skip_reason, updated_at = $3
			WHERE id = $1 AND status = 'pending'
			RETURNING campaign_id
		 )
		 UPDATE campaign SET skipped_count = skipped_count + 1, updated_at = $3
		 WHERE id IN (SELECT campaign_id FROM skipped)
		 RETURNING id",
	)
	.bind(recipient_id)
	.bind(reason.as_str())
	.bind(now())
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// Put recipients a crashed worker left in `sending` back to `pending`.
/// Only rows untouched for [`SENDING_STALE`]: a fresh `sending` row may
/// belong to a send still in flight on another worker.
pub async fn reclaim_stale_sending(db: &PgPool, campaign_id: &str) -> sqlx::Result<u64> {
	let now = now();
	let done = sqlx::query(
		"UPDATE campaign_recipient SET status = 'pending', updated_at = $2
		 WHERE campaign_id = $1 AND status = 'sending' AND updated_at < $3",
	)
	.bind(campaign_id)
	.bind(now)
	.bind(stale_cutoff(now))
	.execute(db)
	.await?;
	Ok(done.rows_affected())
}

/// Cancel a `scheduled` or `sending` campaign of `organization_id`:
/// flip it to `cancelled`, then skip everything not yet handed to mail and
/// add those to `skipped_count`, in one transaction. In-flight rows (fresh
/// `sending`) are left to finish so they are recorded as what they really
/// were; stale ones are skipped since no worker owns them. Recipient claims
/// require the campaign to be `sending`, so once this commits no new send
/// can start. `None` when the campaign is not cancellable (any more).
pub async fn cancel_campaign(
	db: &PgPool,
	campaign_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<u64>> {
	let now = now();
	let mut tx = db.begin().await?;
	let flipped = sqlx::query(
		"UPDATE campaign SET status = 'cancelled', cancelled_at = $3, updated_at = $3
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
		   AND status IN ('scheduled', 'sending')
		 RETURNING id",
	)
	.bind(campaign_id)
	.bind(organization_id)
	.bind(now)
	.fetch_optional(&mut *tx)
	.await?;
	if flipped.is_none() {
		tx.rollback().await?;
		return Ok(None);
	}
	let skipped: i64 = sqlx::query_scalar(
		"WITH skipped AS (
			UPDATE campaign_recipient
			SET status = 'skipped', skip_reason = 'cancelled', updated_at = $2
			WHERE campaign_id = $1
			  AND (status = 'pending' OR (status = 'sending' AND updated_at < $3))
			RETURNING 1
		 ), n AS (SELECT count(*) AS n FROM skipped)
		 UPDATE campaign SET skipped_count = skipped_count + (SELECT n FROM n), updated_at = $2
		 WHERE id = $1
		 RETURNING (SELECT n FROM n)",
	)
	.bind(campaign_id)
	.bind(now)
	.bind(stale_cutoff(now))
	.fetch_one(&mut *tx)
	.await?;
	tx.commit().await?;
	Ok(Some(skipped as u64))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn idempotency_key_is_deterministic() {
		assert_eq!(idempotency_key("cmp_1", "crcp_2"), "campaign:cmp_1:crcp_2");
		assert_eq!(
			idempotency_key("cmp_1", "crcp_2"),
			idempotency_key("cmp_1", "crcp_2")
		);
	}

	#[test]
	fn stale_window_outlasts_any_in_flight_send() {
		assert_eq!(SENDING_STALE, Duration::from_secs(600));
		assert!(SENDING_STALE >= MAIL_SEND_TIMEOUT * 5);
	}

	#[test]
	fn truncates_on_char_boundaries() {
		let long = "é".repeat(800);
		let cut = truncate_error(&long);
		assert!(cut.len() <= MAX_ERROR_LEN);
		assert!(long.starts_with(&cut));
		assert_eq!(truncate_error("short"), "short");
	}

	#[test]
	fn now_has_millisecond_precision() {
		assert_eq!(now().and_utc().timestamp_subsec_nanos() % 1_000_000, 0);
	}
}
