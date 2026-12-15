//! NATS payloads this service reads and publishes. Request and response
//! bodies are in `credits.rs` (`/v1/usage`, `/v1/plan`, ...) and
//! `billing.rs` (`/v1/billing/*`, the Polar webhook); the billing rows are
//! `reloop_service::org_plan`'s.
//!
//! Incoming payloads list only the fields this service reads; serde ignores
//! the rest.

pub mod billing;
pub mod credits;

use serde::{Deserialize, Serialize};

/// `email.sent` (`EmailSentPayload`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailSentPayload {
	pub organization_id: String,
	pub email_log_id: String,
	pub recipient_count: i64,
	/// True when the send path already reserved monthly/daily credits.
	#[serde(default)]
	pub credits_reserved: Option<bool>,
	/// Recipients paid from prepaid credits; never metered.
	#[serde(default)]
	pub prepaid_charged: Option<i64>,
}

/// `inbox.inbound_received` (`InboundEmailReceivedPayload`), the fields
/// credits reads.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailReceivedPayload {
	pub inbound_email_id: String,
	pub organization_id: String,
	#[serde(default)]
	pub is_spam: Option<bool>,
}

/// `organization.created` (`OrganizationCreatedPayload`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationCreatedPayload {
	pub id: String,
}

/// `usage.updated` (`UsageUpdatedPayload`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageUpdatedPayload {
	pub organization_id: String,
	pub credits_used: i64,
	pub credits_remaining: i64,
	pub monthly_credits: i64,
	/// ISO (`Date.toISOString()`).
	pub period_start: String,
	pub period_end: String,
	pub emails_sent_today: i64,
}

/// `quota.exceeded` (`QuotaExceededPayload`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaExceededPayload {
	pub organization_id: String,
	pub credits_used: i64,
	pub monthly_credits: i64,
}

/// `quota.warning` (`QuotaWarningPayload`): the three fields the TS sent
/// (`email` stays empty) plus what the email service needs to mail the
/// organization's owners and admins once per threshold and period
/// (`apps/backend/email/src/subscribers/billing.rs`). The TS left those
/// out, so the email service skipped every warning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWarningPayload {
	pub email: String,
	pub percentage: i64,
	pub resource_type: String,
	pub organization_id: String,
	pub credits_used: i64,
	pub monthly_credits: i64,
	/// ISO (`Date.toISOString()`).
	pub period_end: String,
}
