//! Request and response bodies of the domains routes.

use chrono::NaiveDateTime;
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

/// `domain.status` (Postgres enum `domain_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DomainStatus {
	Pending,
	Verifying,
	Active,
	Suspended,
	Failed,
}

impl DomainStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Verifying => "verifying",
			Self::Active => "active",
			Self::Suspended => "suspended",
			Self::Failed => "failed",
		}
	}
}

/// `GET /v1/domains` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
	/// Case-insensitive substring of the domain name.
	pub q: Option<String>,
	#[param(value_type = Option<String>)]
	pub status: Option<DomainStatus>,
}

/// `AdminModel.domainItem`.
#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainItem {
	pub id: String,
	pub domain: String,
	pub status: String,
	pub organization_id: String,
	pub organization_name: String,
	pub system_verified: bool,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub sending_blocked_at: Option<NaiveDateTime>,
	pub sending_blocked_message: Option<String>,
	pub sending_blocked_source: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `AdminModel.domainsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DomainsResponse {
	pub items: Vec<DomainItem>,
	pub total: i64,
}

/// `AdminModel.updateDomainStatusBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateDomainStatusBody {
	pub status: DomainStatus,
	#[serde(default)]
	pub reason: Option<String>,
}

/// `AdminModel.blockDomainBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct BlockDomainBody {
	/// The customer-facing message, 1-500 characters.
	pub message: String,
}

/// `AdminModel.updateDomainCapBody`. `dailyCapOverride` is required and
/// may be `null` (restore automatic caps).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDomainCapBody {
	#[serde(deserialize_with = "required_nullable")]
	#[schema(value_type = Option<f64>, minimum = 1, maximum = 1000000)]
	pub daily_cap_override: Option<f64>,
	#[serde(default)]
	pub reason: Option<String>,
}

/// A field that must be present but may be `null`.
fn required_nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<f64>, D::Error> {
	Option::<f64>::deserialize(deserializer)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn cap_override_is_required_but_nullable() {
		let null: UpdateDomainCapBody =
			serde_json::from_value(json!({ "dailyCapOverride": null })).unwrap();
		assert_eq!(null.daily_cap_override, None);
		let set: UpdateDomainCapBody =
			serde_json::from_value(json!({ "dailyCapOverride": 10, "reason": "x" })).unwrap();
		assert_eq!(set.daily_cap_override, Some(10.0));
		assert!(serde_json::from_value::<UpdateDomainCapBody>(json!({})).is_err());
	}

	#[test]
	fn statuses_parse() {
		let body: UpdateDomainStatusBody =
			serde_json::from_value(json!({ "status": "suspended" })).unwrap();
		assert_eq!(body.status.as_str(), "suspended");
		assert!(
			serde_json::from_value::<UpdateDomainStatusBody>(json!({ "status": "deleted" }))
				.is_err()
		);
	}
}
