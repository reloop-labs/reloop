//! Request and response bodies of the sending-ips routes
//! (`AdminModel.sendingIp*`, `warmupView`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

use super::warmup::{self, ProviderCounts, ProviderProgress, WarmupState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SendingIpKind {
	Shared,
	Dedicated,
}

impl SendingIpKind {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Shared => "shared",
			Self::Dedicated => "dedicated",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SendingIpStatus {
	Active,
	Disabled,
	Retired,
}

impl SendingIpStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Disabled => "disabled",
			Self::Retired => "retired",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum WarmupOverflow {
	Shared,
	Defer,
}

impl WarmupOverflow {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Shared => "shared",
			Self::Defer => "defer",
		}
	}
}

/// `GET /v1/sending-ips` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
	/// Case-insensitive substring of the address or hostname.
	pub q: Option<String>,
	#[param(value_type = Option<String>)]
	pub kind: Option<SendingIpKind>,
	#[param(value_type = Option<String>)]
	pub status: Option<SendingIpStatus>,
	/// `true` (assigned to an organization) or `false` (unassigned).
	pub assigned: Option<bool>,
}

/// `AdminModel.createSendingIpBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateSendingIpBody {
	/// IPv4 or IPv6, 1-45 characters.
	pub address: String,
	/// PTR / EHLO name, 1-255 characters.
	pub hostname: String,
	pub kind: SendingIpKind,
	#[serde(default)]
	pub notes: Option<String>,
}

/// `AdminModel.updateSendingIpBody`. `notes: null` clears the notes; an
/// absent field keeps the current value.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct UpdateSendingIpBody {
	#[serde(default)]
	pub hostname: Option<String>,
	#[serde(default)]
	pub kind: Option<SendingIpKind>,
	#[serde(default)]
	pub status: Option<SendingIpStatus>,
	#[serde(default, deserialize_with = "crate::models::present")]
	#[schema(value_type = Option<String>)]
	pub notes: Option<Option<String>>,
}

/// `AdminModel.assignSendingIpBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AssignSendingIpBody {
	pub organization_id: String,
	/// Make this the organization's primary IP (always so for its first).
	#[serde(default)]
	pub is_primary: Option<bool>,
	/// Where mail above the day's warm-up cap goes; default `shared`.
	#[serde(default)]
	pub overflow: Option<WarmupOverflow>,
	/// Start the warm-up now (default) or leave it pending.
	#[serde(default)]
	pub start_warmup: Option<bool>,
}

/// `AdminModel.warmupActionBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct WarmupActionBody {
	pub action: warmup::WarmupAction,
}

/// `AdminModel.warmupView`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WarmupView {
	pub id: String,
	pub status: String,
	pub overflow: String,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub providers: Vec<ProviderProgress>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub started_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub completed_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub paused_at: Option<NaiveDateTime>,
}

/// `AdminModel.sendingIpAssignment`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Assignment {
	pub id: String,
	pub organization_id: String,
	pub organization_name: Option<String>,
	pub is_primary: bool,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub assigned_at: NaiveDateTime,
	pub warmup: Option<WarmupView>,
}

/// `AdminModel.sendingIpItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendingIpItem {
	pub id: String,
	pub address: String,
	pub hostname: String,
	/// `shared` or `dedicated`.
	pub kind: String,
	/// `active`, `disabled` or `retired`.
	pub status: String,
	pub notes: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub assignment: Option<Assignment>,
}

/// `AdminModel.sendingIpsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SendingIpsResponse {
	pub items: Vec<SendingIpItem>,
	pub total: i64,
}

/// `AdminModel.organizationSendingIpsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationSendingIpsResponse {
	pub organization_id: String,
	pub dedicated_ip_count: i64,
	pub assigned_count: usize,
	pub items: Vec<SendingIpItem>,
}

/// `POST /v1/sending-ips/{sendingIpId}/notify-owner` response.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotifyOwnerResponse {
	pub owner_email: String,
	pub conversation_id: String,
	pub support_message_sent: bool,
	pub email_queued: bool,
}

/// A `sending_ip` row with its active assignment and warm-up, if any.
#[derive(Debug, Clone, FromRow)]
pub struct SendingIpRow {
	pub id: String,
	pub address: String,
	pub hostname: String,
	pub kind: String,
	pub status: String,
	pub notes: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub assignment_id: Option<String>,
	pub assignment_organization_id: Option<String>,
	pub organization_name: Option<String>,
	pub is_primary: Option<bool>,
	pub assigned_at: Option<NaiveDateTime>,
	pub warmup_id: Option<String>,
	pub warmup_status: Option<String>,
	pub warmup_overflow: Option<String>,
	pub warmup_schedule: Option<Value>,
	pub warmup_started_at: Option<NaiveDateTime>,
	pub warmup_completed_at: Option<NaiveDateTime>,
	pub warmup_paused_at: Option<NaiveDateTime>,
	pub warmup_sent_today: Option<Value>,
}

impl SendingIpRow {
	/// The stored warm-up, when the IP has an active assignment with one.
	pub fn warmup(&self) -> Option<(String, WarmupState)> {
		let id = self.warmup_id.clone()?;
		Some((
			id,
			WarmupState {
				status: self.warmup_status.clone().unwrap_or_default(),
				overflow: self.warmup_overflow.clone().unwrap_or_default(),
				schedule: self
					.warmup_schedule
					.as_ref()
					.map(warmup::parse_schedule)
					.unwrap_or_default(),
				started_at: self.warmup_started_at,
				completed_at: self.warmup_completed_at,
				paused_at: self.warmup_paused_at,
				sent_today: ProviderCounts::normalize(self.warmup_sent_today.as_ref()),
			},
		))
	}

	/// `toSendingIpItem`.
	pub fn into_item(self, now: NaiveDateTime) -> SendingIpItem {
		let warmup = self.warmup().map(|(id, state)| {
			let progress = warmup::progress(&state, now);
			WarmupView {
				id,
				status: state.status,
				overflow: state.overflow,
				day: progress.day,
				daily_cap: progress.daily_cap,
				sent_today: progress.sent_today,
				providers: progress.providers,
				started_at: state.started_at,
				completed_at: state.completed_at,
				paused_at: state.paused_at,
			}
		});
		let assignment = match (
			self.assignment_id,
			self.assignment_organization_id,
			self.assigned_at,
		) {
			(Some(id), Some(organization_id), Some(assigned_at)) => Some(Assignment {
				id,
				organization_id,
				organization_name: self.organization_name,
				is_primary: self.is_primary.unwrap_or(false),
				assigned_at,
				warmup,
			}),
			_ => None,
		};
		SendingIpItem {
			id: self.id,
			address: self.address,
			hostname: self.hostname,
			kind: self.kind,
			status: self.status,
			notes: self.notes,
			created_at: self.created_at,
			updated_at: self.updated_at,
			assignment,
		}
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	#[test]
	fn notes_distinguish_null_from_absent() {
		let absent: UpdateSendingIpBody = serde_json::from_value(json!({})).unwrap();
		assert_eq!(absent.notes, None);
		let null: UpdateSendingIpBody = serde_json::from_value(json!({ "notes": null })).unwrap();
		assert_eq!(null.notes, Some(None));
		let set: UpdateSendingIpBody = serde_json::from_value(json!({ "notes": "x" })).unwrap();
		assert_eq!(set.notes, Some(Some("x".into())));
	}

	#[test]
	fn assigned_query_takes_true_or_false() {
		let q: ListQuery = crate::extract::parse_query("assigned=true&kind=dedicated").unwrap();
		assert_eq!(q.assigned, Some(true));
		assert_eq!(q.kind, Some(SendingIpKind::Dedicated));
		assert!(crate::extract::parse_query::<ListQuery>("assigned=yes").is_err());
	}

	#[test]
	fn item_json_matches_ts() {
		let at = NaiveDate::from_ymd_opt(2026, 12, 1)
			.unwrap()
			.and_hms_opt(0, 0, 0)
			.unwrap();
		let row = SendingIpRow {
			id: "sip_1".into(),
			address: "203.0.113.7".into(),
			hostname: "mta1.reloop.sh".into(),
			kind: "dedicated".into(),
			status: "active".into(),
			notes: None,
			created_at: at,
			updated_at: at,
			assignment_id: Some("osi_1".into()),
			assignment_organization_id: Some("org_1".into()),
			organization_name: Some("Acme".into()),
			is_primary: Some(true),
			assigned_at: Some(at),
			warmup_id: Some("ipw_1".into()),
			warmup_status: Some("active".into()),
			warmup_overflow: Some("shared".into()),
			warmup_schedule: Some(serde_json::to_value(&*warmup::DEFAULT_WARMUP_SCHEDULE).unwrap()),
			warmup_started_at: Some(at),
			warmup_completed_at: None,
			warmup_paused_at: None,
			warmup_sent_today: Some(json!({})),
		};
		let item = serde_json::to_value(row.clone().into_item(at)).unwrap();
		assert_eq!(item["assignment"]["warmup"]["day"], 1);
		assert_eq!(item["assignment"]["warmup"]["dailyCap"], 200);
		assert_eq!(
			item["assignment"]["warmup"]["providers"][1],
			json!({ "provider": "microsoft", "dailyCap": 60, "sentToday": 0 })
		);
		assert_eq!(item["assignment"]["assignedAt"], "2026-12-01T00:00:00.000Z");
		assert_eq!(item["notes"], json!(null));

		let unassigned = SendingIpRow {
			assignment_id: None,
			warmup_id: None,
			..row
		};
		assert_eq!(
			serde_json::to_value(unassigned.into_item(at)).unwrap()["assignment"],
			json!(null)
		);
	}
}
