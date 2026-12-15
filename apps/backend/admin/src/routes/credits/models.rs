//! Request and response types of the credits routes
//! (`AdminModel.creditsDetailResponse`, `topupBody`, `topupResponse`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::ToSchema;

/// `AdminModel.creditsBalance`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreditsBalance {
	pub organization_id: String,
	pub organization_name: String,
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub current_period_start: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub current_period_end: NaiveDateTime,
}

/// An `organization_credits` row.
#[derive(Debug, Clone, FromRow)]
pub struct CreditsRow {
	pub credits_used: i32,
	pub credits_remaining: i32,
	pub monthly_credits: i32,
	pub status: String,
	pub current_period_start: NaiveDateTime,
	pub current_period_end: NaiveDateTime,
}

/// `AdminModel.ledgerItem`.
#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerItem {
	pub id: String,
	pub entry_type: String,
	pub delta: i32,
	pub balance_after: i32,
	pub reason: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `AdminModel.creditsDetailResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreditsDetailResponse {
	pub balance: Option<CreditsBalance>,
	pub ledger: Vec<LedgerItem>,
}

/// `AdminModel.topupBody`. `amount` is checked by
/// [`super::topup::validate_amount`] (a whole number, 1..=100,000,000, or
/// a string holding one, which Elysia's `t.Integer` also accepted).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TopupBody {
	pub organization_id: String,
	#[schema(value_type = i64, minimum = 1, maximum = 100_000_000)]
	pub amount: serde_json::Value,
	#[serde(default)]
	pub reason: Option<String>,
}
