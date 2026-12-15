//! `inbox.inbound_received` → charge one credit per non-spam received email
//! (`inbound.subscriber.ts`).
//!
//! The charge itself is in `receive_charge.rs` and is idempotent per
//! inbound email, so redelivered events are safe. The usage snapshot comes
//! from the same transaction as the charge (the TS re-read the credits row
//! afterwards, which a concurrent charge could change).

use crate::{
	models::InboundEmailReceivedPayload,
	receive_charge::{ReceiveSkip, charge_receive_credits},
	state::AppState,
	usage_events::{UsageSnapshot, publish_usage_after_charge},
};

pub async fn handle_inbound_received(
	state: &AppState,
	payload: InboundEmailReceivedPayload,
) -> anyhow::Result<()> {
	if payload.is_spam == Some(true) {
		return Ok(());
	}
	let organization_id = payload.organization_id.as_str();
	let inbound_email_id = payload.inbound_email_id.as_str();
	let result = charge_receive_credits(&state.db, organization_id, inbound_email_id)
		.await
		.map_err(|error| error.context("Failed to charge credits for received email"))?;
	let charged = match result {
		Ok(charged) => charged,
		Err(ReceiveSkip::AlreadyCharged | ReceiveSkip::Spam) => return Ok(()),
		Err(skip) => {
			tracing::warn!(
				organization_id,
				inbound_email_id,
				reason = ?skip,
				"INBOUND_EMAIL_RECEIVED does not match a stored email; not charged"
			);
			return Ok(());
		}
	};

	let snapshot = UsageSnapshot {
		credits_used: charged.charge.credits_used,
		credits_remaining: charged.charge.credits_remaining,
		monthly_credits: charged.monthly_credits,
		period_start: charged.period_start,
		period_end: charged.period_end,
		overage_enabled: charged.overage_enabled,
		prepaid_remaining: Some(charged.prepaid_remaining),
	};
	publish_usage_after_charge(
		state,
		organization_id,
		&format!("inbound:{inbound_email_id}"),
		i64::from(1 - charged.charge.from_prepaid),
		&snapshot,
	)
	.await;
	Ok(())
}
