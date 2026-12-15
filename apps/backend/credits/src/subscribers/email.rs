//! `email.sent` → record the send's credits once (`email.subscriber.ts`).
//!
//! Redelivery is safe twice over: the event is claimed in Redis
//! (`credits:email-sent:<emailLogId>`) before any work, and inside the
//! transaction the organization's credits row is locked before the
//! `email_send.email_log_id` check, so two copies processed at once are
//! serialized and the second finds the first's row. The claim is released
//! on failure so a redelivery can retry.
//!
//! Fixes relative to the TS:
//! - the ledger's `balance_after` and the usage snapshot come from the
//!   `UPDATE ... RETURNING` of the charge, not from a read taken before it
//!   (a concurrent charge made them stale);
//! - the organization is checked against the `email_log` row; an event that
//!   names another organization, or no known email, is skipped;
//! - a negative `recipientCount` (which would have credited the balance)
//!   is skipped.

use anyhow::Context;
use reloop_service::{
	billing::now_millis,
	org_plan::{LedgerEntry, LedgerEntryType, insert_ledger_entry},
};
use sqlx::PgPool;

use crate::{
	db::credits as db,
	idempotency::{claim_bus_event, release_bus_event},
	models::EmailSentPayload,
	org_billing::lock_org_billing,
	state::AppState,
	usage_events::{UsageSnapshot, publish_usage_after_charge},
};

pub async fn handle_email_sent(state: &AppState, payload: EmailSentPayload) -> anyhow::Result<()> {
	let organization_id = payload.organization_id.as_str();
	let email_log_id = Some(payload.email_log_id.as_str()).filter(|id| !id.is_empty());
	let dedupe_key = email_log_id.map(|id| format!("email-sent:{id}"));
	if let Some(key) = &dedupe_key
		&& !claim_bus_event(&state.dedupe, key).await
	{
		tracing::info!(
			organization_id,
			email_log_id = payload.email_log_id,
			"Duplicate EMAIL_SENT ignored"
		);
		return Ok(());
	}
	tracing::info!(
		organization_id,
		count = payload.recipient_count,
		"Handling EMAIL_SENT"
	);

	let snapshot = match charge_email_sent(&state.db, &payload).await {
		Ok(snapshot) => snapshot,
		Err(error) => {
			if let Some(key) = &dedupe_key {
				release_bus_event(&state.dedupe, key).await;
			}
			return Err(error.context("Failed to deduct credits"));
		}
	};
	let Some(snapshot) = snapshot else {
		return Ok(());
	};

	let prepaid_charged = payload.prepaid_charged.unwrap_or(0).max(0);
	publish_usage_after_charge(
		state,
		organization_id,
		&format!("email:{}", payload.email_log_id),
		(payload.recipient_count - prepaid_charged).max(0),
		&snapshot,
	)
	.await;
	tracing::info!(organization_id, "Deducted credits, published USAGE_UPDATED");
	Ok(())
}

/// The database half: `None` when there is nothing to charge (already
/// recorded, or an event that does not check out).
pub async fn charge_email_sent(
	db: &PgPool,
	payload: &EmailSentPayload,
) -> anyhow::Result<Option<UsageSnapshot>> {
	let organization_id = payload.organization_id.as_str();
	anyhow::ensure!(
		!organization_id.is_empty(),
		"organizationId is required for credit checks"
	);
	if payload.recipient_count < 0 {
		tracing::warn!(
			organization_id,
			count = payload.recipient_count,
			"EMAIL_SENT with a negative recipient count ignored"
		);
		return Ok(None);
	}
	let count = i32::try_from(payload.recipient_count).context("recipientCount is too large")?;
	let email_log_id = Some(payload.email_log_id.as_str()).filter(|id| !id.is_empty());
	let mut tx = db.begin().await?;

	if let Some(log_id) = email_log_id {
		match db::email_log_organization(&mut tx, log_id).await? {
			Some(owner) if owner == organization_id => {}
			Some(_) => {
				tracing::warn!(
					organization_id,
					email_log_id = log_id,
					"EMAIL_SENT names another organization than its email log; skipped"
				);
				return Ok(None);
			}
			None => {
				tracing::warn!(
					organization_id,
					email_log_id = log_id,
					"EMAIL_SENT for an unknown email log; skipped"
				);
				return Ok(None);
			}
		}
	}

	// Locks the credits row (and provisions or rolls the period over).
	let billing = lock_org_billing(&mut tx, organization_id).await?;
	let credits = &billing.credits;
	// After the lock: a send that opened (or rolled over) the period must
	// not be stamped before that period's start.
	let now = now_millis();

	if let Some(log_id) = email_log_id
		&& db::email_send_exists(&mut tx, log_id).await?
	{
		tracing::info!(
			organization_id,
			email_log_id = log_id,
			"Email already processed, skipping credit deduction"
		);
		return Ok(None);
	}

	let send_id = db::insert_email_send(
		&mut tx,
		organization_id,
		&credits.id,
		email_log_id,
		count,
		now,
	)
	.await?;

	// The send path reserves credits itself; only charge when it did not.
	let (credits_used, credits_remaining) = if payload.credits_reserved == Some(true) {
		(credits.credits_used, credits.credits_remaining)
	} else {
		db::charge_sent_credits(&mut tx, &credits.id, count, now).await?
	};

	let reason = format!("Sent email with {count} recipients");
	insert_ledger_entry(
		&mut tx,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &credits.id,
			entry_type: LedgerEntryType::EmailSent,
			delta: -count,
			balance_after: credits_remaining,
			reason: Some(&reason),
			reference_id: Some(&send_id),
		},
	)
	.await?;

	let snapshot = UsageSnapshot {
		credits_used,
		credits_remaining,
		monthly_credits: credits.monthly_credits,
		period_start: credits.current_period_start,
		period_end: credits.current_period_end,
		overage_enabled: billing.plan.overage_enabled,
		prepaid_remaining: Some(credits.usable_prepaid(now)),
	};
	tx.commit().await?;
	Ok(Some(snapshot))
}
