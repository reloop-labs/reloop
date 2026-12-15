//! Request and response bodies of the suppressions routes.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

/// `reason` filter: a system suppression reason, or `blocked` (blocked
/// without one, e.g. a manual block).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReasonFilter {
	HardBounce,
	SpamComplaint,
	MailboxFull,
	Blocked,
}

impl ReasonFilter {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::HardBounce => "hard_bounce",
			Self::SpamComplaint => "spam_complaint",
			Self::MailboxFull => "mailbox_full",
			Self::Blocked => "blocked",
		}
	}
}

/// `GET /v1/suppressions` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
	/// Case-insensitive substring of the address.
	pub q: Option<String>,
	#[param(value_type = Option<String>)]
	pub reason: Option<ReasonFilter>,
}

/// `AdminModel.suppressionItem`.
#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuppressionItem {
	pub id: String,
	pub email: String,
	pub status: String,
	pub suppression_reason: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suppressed_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub organization_id: String,
	pub organization_name: String,
}

/// `AdminModel.suppressionsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuppressionsResponse {
	pub items: Vec<SuppressionItem>,
	pub total: i64,
}

/// `AdminModel.removeSuppressionResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RemoveSuppressionResponse {
	pub success: bool,
	/// Rows cleared in the contact's organization.
	pub cleared: usize,
}
