//! Bodies for the sending IP list (group `sending_ips`):
//! `DomainModel.organizationSendingIpsResponse` and its parts, and the rows
//! `db.rs` reads. Field order is the TS schema's, which is the order Elysia
//! serializes them in.

use chrono::NaiveDateTime;
use reloop_service::billing::iso;
use serde::{Serialize, Serializer};
use serde_json::Value;
use sqlx::FromRow;
use utoipa::ToSchema;

use super::warmup::{
	self, ProviderCounts, WarmupOverflow, WarmupProgressProvider, WarmupProgressView,
	WarmupSnapshot, WarmupStatus,
};

/// A `Date` as `Date.toISOString()`.
fn ts<S: Serializer>(at: &NaiveDateTime, serializer: S) -> Result<S::Ok, S::Error> {
	serializer.serialize_str(&iso(*at))
}

/// A `Date | null` as `Date.toISOString()` or `null`.
fn ts_opt<S: Serializer>(at: &Option<NaiveDateTime>, serializer: S) -> Result<S::Ok, S::Error> {
	match at {
		Some(at) => serializer.serialize_str(&iso(*at)),
		None => serializer.serialize_none(),
	}
}

/// `DomainModel.sendingIpWarmup`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendingIpWarmup {
	pub status: WarmupStatus,
	pub overflow: WarmupOverflow,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
	pub providers: Vec<WarmupProgressProvider>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub started_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub completed_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub paused_at: Option<NaiveDateTime>,
}

impl From<WarmupProgressView> for SendingIpWarmup {
	fn from(view: WarmupProgressView) -> Self {
		Self {
			status: view.status,
			overflow: view.overflow,
			day: view.day,
			daily_cap: view.daily_cap,
			sent_today: view.sent_today,
			providers: view.providers,
			started_at: view.started_at,
			completed_at: view.completed_at,
			paused_at: view.paused_at,
		}
	}
}

/// `DomainModel.organizationSendingIp`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationSendingIp {
	pub id: String,
	pub address: String,
	pub hostname: String,
	pub is_primary: bool,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub assigned_at: NaiveDateTime,
	pub warmup: Option<SendingIpWarmup>,
}

/// `DomainModel.organizationSendingIpsResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationSendingIpsResponse {
	pub dedicated_ip_count: i64,
	pub assigned_count: i64,
	pub items: Vec<OrganizationSendingIp>,
}

/// `DomainModel.unauthorized` (the route's declared 403).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct UnauthorizedBody {
	/// `Unauthorized access`.
	pub message: String,
}

/// The `ip_warmup` columns `snapshotFromRow` reads.
#[derive(Debug, Clone, FromRow)]
pub struct WarmupRow {
	pub status: String,
	pub overflow: String,
	pub schedule: Value,
	pub started_at: Option<NaiveDateTime>,
	pub completed_at: Option<NaiveDateTime>,
	pub paused_at: Option<NaiveDateTime>,
	pub sent_today_by_provider: Value,
	pub daily_window_start: NaiveDateTime,
}

impl WarmupRow {
	/// `snapshotFromRow`. Timestamps keep millisecond precision, as the
	/// JS `Date`s drizzle reads do. An error where the TS would throw
	/// reading the row (an unknown enum value or a schedule that is not
	/// one).
	pub fn snapshot(&self) -> anyhow::Result<WarmupSnapshot> {
		use reloop_service::billing::truncate_millis;
		let ms = |at: Option<NaiveDateTime>| at.map(truncate_millis);
		Ok(WarmupSnapshot {
			status: WarmupStatus::parse(&self.status)
				.ok_or_else(|| anyhow::anyhow!("unknown ip_warmup status {}", self.status))?,
			overflow: WarmupOverflow::parse(&self.overflow)
				.ok_or_else(|| anyhow::anyhow!("unknown ip_warmup overflow {}", self.overflow))?,
			schedule: warmup::parse_schedule(&self.schedule)
				.ok_or_else(|| anyhow::anyhow!("ip_warmup schedule is not a schedule"))?,
			started_at: ms(self.started_at),
			completed_at: ms(self.completed_at),
			paused_at: ms(self.paused_at),
			sent_today_by_provider: ProviderCounts::normalize(Some(&self.sent_today_by_provider)),
			daily_window_start: truncate_millis(self.daily_window_start),
		})
	}
}

/// One active assignment of `listOrganizationSendingIps`: the IP, the
/// assignment and its warm-up (left join).
#[derive(Debug, Clone, FromRow)]
pub struct OrganizationSendingIpRow {
	pub id: String,
	pub address: String,
	pub hostname: String,
	pub is_primary: bool,
	pub assigned_at: NaiveDateTime,
	pub warmup_id: Option<String>,
	pub warmup_status: Option<String>,
	pub warmup_overflow: Option<String>,
	pub warmup_schedule: Option<Value>,
	pub warmup_started_at: Option<NaiveDateTime>,
	pub warmup_completed_at: Option<NaiveDateTime>,
	pub warmup_paused_at: Option<NaiveDateTime>,
	pub warmup_sent_today_by_provider: Option<Value>,
	pub warmup_daily_window_start: Option<NaiveDateTime>,
}

impl OrganizationSendingIpRow {
	/// The joined warm-up row, when there is one.
	pub fn warmup(&self) -> Option<WarmupRow> {
		self.warmup_id.as_ref()?;
		Some(WarmupRow {
			status: self.warmup_status.clone().unwrap_or_default(),
			overflow: self.warmup_overflow.clone().unwrap_or_default(),
			schedule: self.warmup_schedule.clone().unwrap_or(Value::Null),
			started_at: self.warmup_started_at,
			completed_at: self.warmup_completed_at,
			paused_at: self.warmup_paused_at,
			sent_today_by_provider: self
				.warmup_sent_today_by_provider
				.clone()
				.unwrap_or(Value::Null),
			daily_window_start: self.warmup_daily_window_start.unwrap_or_default(),
		})
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	#[test]
	fn response_json_matches_ts() {
		let at = NaiveDate::from_ymd_opt(2026, 12, 1)
			.unwrap()
			.and_hms_micro_opt(0, 0, 0, 123_456)
			.unwrap();
		let row = OrganizationSendingIpRow {
			id: "sip_1".into(),
			address: "203.0.113.7".into(),
			hostname: "mta1.reloop.sh".into(),
			is_primary: true,
			assigned_at: at,
			warmup_id: Some("ipw_1".into()),
			warmup_status: Some("active".into()),
			warmup_overflow: Some("shared".into()),
			warmup_schedule: Some(serde_json::to_value(&*warmup::DEFAULT_WARMUP_SCHEDULE).unwrap()),
			warmup_started_at: Some(at),
			warmup_completed_at: None,
			warmup_paused_at: None,
			warmup_sent_today_by_provider: Some(json!({ "gmail": 3 })),
			warmup_daily_window_start: Some(at),
		};
		let view = warmup::warmup_progress_view(&row.warmup().unwrap().snapshot().unwrap(), at);
		let body = OrganizationSendingIpsResponse {
			dedicated_ip_count: 1,
			assigned_count: 1,
			items: vec![OrganizationSendingIp {
				id: row.id.clone(),
				address: row.address.clone(),
				hostname: row.hostname.clone(),
				is_primary: row.is_primary,
				assigned_at: row.assigned_at,
				warmup: Some(view.into()),
			}],
		};
		let text = serde_json::to_string(&body).unwrap();
		assert_eq!(
			text,
			concat!(
				r#"{"dedicatedIpCount":1,"assignedCount":1,"items":[{"id":"sip_1","address":"203.0.113.7","#,
				r#""hostname":"mta1.reloop.sh","isPrimary":true,"assignedAt":"2026-12-01T00:00:00.123Z","#,
				r#""warmup":{"status":"active","overflow":"shared","day":1,"dailyCap":200,"sentToday":3,"#,
				r#""providers":[{"provider":"gmail","dailyCap":80,"sentToday":3},"#,
				r#"{"provider":"microsoft","dailyCap":60,"sentToday":0},"#,
				r#"{"provider":"yahoo","dailyCap":30,"sentToday":0},"#,
				r#"{"provider":"apple","dailyCap":16,"sentToday":0},"#,
				r#"{"provider":"other","dailyCap":14,"sentToday":0}],"#,
				r#""startedAt":"2026-12-01T00:00:00.123Z","completedAt":null,"pausedAt":null}}]}"#
			)
		);

		let bare = OrganizationSendingIpRow {
			warmup_id: None,
			..row
		};
		assert!(bare.warmup().is_none());
	}

	#[test]
	fn bad_rows_are_errors() {
		let row = WarmupRow {
			status: "active".into(),
			overflow: "shared".into(),
			schedule: json!({ "not": "a schedule" }),
			started_at: None,
			completed_at: None,
			paused_at: None,
			sent_today_by_provider: json!({}),
			daily_window_start: NaiveDateTime::default(),
		};
		assert!(row.snapshot().is_err());
		assert!(
			WarmupRow {
				schedule: json!([]),
				status: "bogus".into(),
				..row.clone()
			}
			.snapshot()
			.is_err()
		);
		assert!(
			WarmupRow {
				schedule: json!([]),
				..row
			}
			.snapshot()
			.is_ok()
		);
	}
}
