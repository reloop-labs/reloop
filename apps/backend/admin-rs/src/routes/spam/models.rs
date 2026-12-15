//! Request and response bodies of the spam routes (`AdminModel.spam*`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::spam_risk::{RiskLevel, RiskSignal};

/// `GET /v1/spam/organizations` query.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// Lowest level listed, default `medium`.
	#[param(value_type = Option<String>)]
	pub min_level: Option<RiskLevel>,
}

/// `AdminModel.spamRiskReport.stats`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamStats {
	pub sent_7d: i64,
	pub bounced_7d: i64,
	pub complaints_7d: i64,
	pub sent_24h: i64,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
	pub active_sending_block: bool,
	pub past_sending_blocks: i64,
}

/// One domain of the report, with its own signals.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainReport {
	pub domain: String,
	pub status: String,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub registered_at: Option<NaiveDateTime>,
	pub signals: Vec<RiskSignal>,
}

/// `AdminModel.spamRiskReport`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamRiskReport {
	pub organization_id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	pub is_suspect: bool,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub score: i64,
	pub level: RiskLevel,
	pub signals: Vec<RiskSignal>,
	pub stats: SpamStats,
	pub domains: Vec<DomainReport>,
}

/// `AdminModel.spamRiskListResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SpamRiskListResponse {
	pub items: Vec<SpamRiskReport>,
	/// Organizations at or above `minLevel` (before `limit`).
	pub total: usize,
	/// Active candidate organizations scored.
	pub scanned: usize,
}

/// `AdminModel.spamBlockBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamBlockBody {
	/// 1-500 characters.
	pub reason: String,
	#[serde(default)]
	pub ban_users: Option<bool>,
}

/// `AdminModel.spamUnblockBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamUnblockBody {
	/// 1-500 characters.
	pub reason: String,
	#[serde(default)]
	pub unban_users: Option<bool>,
}

/// `AdminModel.spamBlockResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamBlockResponse {
	pub success: bool,
	/// Always `suspended`.
	pub status: &'static str,
	pub risk_score: i64,
	pub risk_level: RiskLevel,
	pub banned_user_count: usize,
}

/// `AdminModel.spamUnblockResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamUnblockResponse {
	pub success: bool,
	/// Always `active`.
	pub status: &'static str,
	pub released_sending_blocks: u64,
	pub unbanned_user_count: usize,
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	#[test]
	fn report_field_names_match_ts() {
		let at = NaiveDate::from_ymd_opt(2026, 1, 2)
			.unwrap()
			.and_hms_opt(3, 4, 5)
			.unwrap();
		let report = SpamRiskReport {
			organization_id: "o".into(),
			name: "n".into(),
			slug: "s".into(),
			status: "active".into(),
			is_suspect: false,
			created_at: at,
			score: 5,
			level: RiskLevel::Low,
			signals: vec![RiskSignal {
				domain: Some("a.com".into()),
				..RiskSignal::new("x", 5, "d")
			}],
			stats: SpamStats {
				sent_7d: 1,
				bounced_7d: 2,
				complaints_7d: 3,
				sent_24h: 4,
				bounce_rate: 0.5,
				complaint_rate: 0.0,
				active_sending_block: false,
				past_sending_blocks: 0,
			},
			domains: vec![DomainReport {
				domain: "a.com".into(),
				status: "active".into(),
				registered_at: None,
				signals: vec![RiskSignal::new("y", 1, "e")],
			}],
		};
		assert_eq!(
			serde_json::to_value(&report).unwrap(),
			json!({
				"organizationId": "o", "name": "n", "slug": "s", "status": "active",
				"isSuspect": false, "createdAt": "2026-01-02T03:04:05.000Z",
				"score": 5, "level": "low",
				"signals": [{ "id": "x", "points": 5, "detail": "d", "domain": "a.com" }],
				"stats": {
					"sent7d": 1, "bounced7d": 2, "complaints7d": 3, "sent24h": 4,
					"bounceRate": 0.5, "complaintRate": 0.0,
					"activeSendingBlock": false, "pastSendingBlocks": 0
				},
				"domains": [{
					"domain": "a.com", "status": "active", "registeredAt": null,
					"signals": [{ "id": "y", "points": 1, "detail": "e" }]
				}]
			})
		);
	}
}
