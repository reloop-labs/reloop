//! One credit per received (non-spam) email, port of `chargeReceiveCredits`
//! and `applyReceiveCharge` from `@reloop/db/reserve-send-credits`.
//!
//! Received mail draws from the same monthly pool as sends. It is never
//! refused: the balance floors at zero (later sends are what get blocked)
//! while `credits_used` keeps counting so overage covers it. Once the
//! monthly pool is empty an unexpired prepaid balance pays instead.
//! Self-hosted (unlimited) only tracks usage.
//!
//! Idempotent per inbound email: the credits row is locked first, then the
//! ledger is checked for an `email_received` entry referencing the email,
//! so concurrent redeliveries are serialized and only one charges.
//!
//! Deliberate difference from the TS: provisioning and period rollover go
//! through the billing path (`lock_org_billing`, as `email.sent` already
//! did through `getOrProvisionCredits`), not the send path's
//! `ensureActiveCredits`. So a receive charge on an ended period refills
//! from the plan (`rollover_allowance`, not `monthly_credits`), writes the
//! `period_reset` ledger row and moves the `organization_subscription`
//! period; it also expires prepaid credits (a Pay as you go org with an
//! expired pack goes back to Free); and a brand-new org gets its plan and
//! subscription rows with the plan's monthly emails. One rollover rule for
//! every path this service runs.

use reloop_service::{
	billing::{is_self_hosted, now_millis},
	org_plan::{LedgerEntry, LedgerEntryType, insert_ledger_entry},
};
use sqlx::PgPool;

use crate::{db::credits as db, org_billing::lock_org_billing};

/// `applyReceiveCharge`'s result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiveCharge {
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub delta: i32,
	pub from_prepaid: i32,
}

/// `applyReceiveCharge`: the counters after one received email.
pub fn apply_receive_charge(
	credits_used: i32,
	credits_remaining: i32,
	prepaid_remaining: i32,
	unlimited: bool,
) -> ReceiveCharge {
	let credits_used = credits_used.saturating_add(1);
	let prepaid = prepaid_remaining.max(0);
	if !unlimited && credits_remaining <= 0 && prepaid > 0 {
		return ReceiveCharge {
			credits_used,
			credits_remaining,
			delta: -1,
			from_prepaid: 1,
		};
	}
	let next_remaining = if unlimited {
		credits_remaining
	} else {
		(credits_remaining - 1).max(0)
	};
	ReceiveCharge {
		credits_used,
		credits_remaining: next_remaining,
		delta: next_remaining - credits_remaining,
		from_prepaid: 0,
	}
}

/// A charge that was applied, with what the usage events need.
#[derive(Debug, Clone)]
pub struct ReceiveChargeResult {
	pub charge: ReceiveCharge,
	pub monthly_credits: i32,
	pub period_start: chrono::NaiveDateTime,
	pub period_end: chrono::NaiveDateTime,
	pub overage_enabled: bool,
	/// Unexpired prepaid balance after the charge.
	pub prepaid_remaining: i32,
}

/// Why an inbound email was not charged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiveSkip {
	AlreadyCharged,
	/// No such `inbound_email` row.
	UnknownEmail,
	/// The row belongs to another organization than the event named.
	OrganizationMismatch,
	/// The stored status is `spam`.
	Spam,
}

/// `chargeReceiveCredits`. The inbound email is looked up first: the
/// organization comes from its row, not from the event.
pub async fn charge_receive_credits(
	db: &PgPool,
	organization_id: &str,
	inbound_email_id: &str,
) -> anyhow::Result<Result<ReceiveChargeResult, ReceiveSkip>> {
	anyhow::ensure!(
		!organization_id.is_empty(),
		"organizationId is required for credit checks"
	);
	let now = now_millis();
	let mut tx = db.begin().await?;

	match db::inbound_email_owner(&mut tx, inbound_email_id).await? {
		None => return Ok(Err(ReceiveSkip::UnknownEmail)),
		Some((owner, _)) if owner != organization_id => {
			return Ok(Err(ReceiveSkip::OrganizationMismatch));
		}
		Some((_, status)) if status == "spam" => return Ok(Err(ReceiveSkip::Spam)),
		Some(_) => {}
	}

	let billing = lock_org_billing(&mut tx, organization_id).await?;
	let locked = &billing.credits;
	if db::receive_charge_exists(&mut tx, organization_id, inbound_email_id).await? {
		return Ok(Err(ReceiveSkip::AlreadyCharged));
	}

	let prepaid_before = locked.usable_prepaid(now);
	let charge = apply_receive_charge(
		locked.credits_used,
		locked.credits_remaining,
		prepaid_before,
		is_self_hosted(),
	);
	db::store_receive_charge(
		&mut tx,
		&locked.id,
		charge.credits_used,
		charge.credits_remaining,
		charge.from_prepaid,
		now,
	)
	.await?;
	insert_ledger_entry(
		&mut tx,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &locked.id,
			entry_type: LedgerEntryType::EmailReceived,
			delta: charge.delta,
			balance_after: charge.credits_remaining,
			reason: Some("Inbound email received"),
			reference_id: Some(inbound_email_id),
		},
	)
	.await?;
	tx.commit().await?;

	Ok(Ok(ReceiveChargeResult {
		charge,
		monthly_credits: locked.monthly_credits,
		period_start: locked.current_period_start,
		period_end: locked.current_period_end,
		overage_enabled: billing.plan.overage_enabled,
		prepaid_remaining: prepaid_before - charge.from_prepaid,
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn charges_the_monthly_pool_first() {
		assert_eq!(
			apply_receive_charge(10, 5, 100, false),
			ReceiveCharge {
				credits_used: 11,
				credits_remaining: 4,
				delta: -1,
				from_prepaid: 0
			}
		);
	}

	#[test]
	fn floors_at_zero_without_prepaid() {
		assert_eq!(
			apply_receive_charge(6000, 0, 0, false),
			ReceiveCharge {
				credits_used: 6001,
				credits_remaining: 0,
				delta: 0,
				from_prepaid: 0
			}
		);
	}

	#[test]
	fn uses_prepaid_once_the_pool_is_empty() {
		assert_eq!(
			apply_receive_charge(6000, 0, 3, false),
			ReceiveCharge {
				credits_used: 6001,
				credits_remaining: 0,
				delta: -1,
				from_prepaid: 1
			}
		);
		// A negative prepaid figure counts as none.
		assert_eq!(apply_receive_charge(1, 0, -4, false).from_prepaid, 0);
	}

	#[test]
	fn unlimited_only_tracks_usage() {
		assert_eq!(
			apply_receive_charge(7, 0, 50, true),
			ReceiveCharge {
				credits_used: 8,
				credits_remaining: 0,
				delta: 0,
				from_prepaid: 0
			}
		);
	}
}
