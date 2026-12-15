//! Request and response types of the startup program routes
//! (`model/startup-application.model.ts`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::models::{ts, ts_opt};

/// `startup_application_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApplicationStatus {
	Pending,
	Approved,
	Rejected,
	Contacted,
}

impl ApplicationStatus {
	pub const ALL: [Self; 4] = [
		Self::Pending,
		Self::Approved,
		Self::Rejected,
		Self::Contacted,
	];

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Approved => "approved",
			Self::Rejected => "rejected",
			Self::Contacted => "contacted",
		}
	}

	pub fn parse(value: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|s| s.as_str() == value)
	}
}

/// `StartupApplicationModel.item`: a `startup_application` row.
#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct StartupApplication {
	pub id: String,
	pub email: String,
	pub full_name: String,
	pub company: String,
	pub website: Option<String>,
	pub role: Option<String>,
	pub monthly_volume: Option<String>,
	pub use_case: String,
	#[schema(value_type = ApplicationStatus)]
	pub status: String,
	#[serde(serialize_with = "ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub reviewed_at: Option<NaiveDateTime>,
	pub review_note: Option<String>,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
}

/// `StartupApplicationModel.listResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct ApplicationsResponse {
	pub items: Vec<StartupApplication>,
	pub total: i64,
}

/// Query of `GET /v1/startup-applications`.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListApplicationsQuery {
	/// 1 to 200, default 50.
	pub limit: Option<i64>,
	/// 0 to 10,000, default 0.
	pub offset: Option<i64>,
	/// `pending`, `approved`, `rejected` or `contacted`; any other value
	/// matches nothing.
	pub status: Option<String>,
	/// Matches email, company or full name (case-insensitive).
	pub q: Option<String>,
}

/// `StartupApplicationModel.updateBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewBody {
	pub status: ApplicationStatus,
	/// At most 5,000 characters; blank clears the note.
	#[serde(default)]
	pub review_note: Option<String>,
}

/// `StartupApplicationModel.createBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateBody {
	/// An email address, 3 to 255 characters.
	pub email: String,
	/// 1 to 120 characters.
	pub full_name: String,
	/// 1 to 160 characters.
	pub company: String,
	/// At most 255 characters.
	#[serde(default)]
	pub website: Option<String>,
	/// At most 120 characters.
	#[serde(default)]
	pub role: Option<String>,
	/// At most 60 characters.
	#[serde(default)]
	pub monthly_volume: Option<String>,
	/// 10 to 5,000 characters.
	pub use_case: String,
}

/// A validated, normalized application ready to insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApplication {
	pub email: String,
	pub full_name: String,
	pub company: String,
	pub website: Option<String>,
	pub role: Option<String>,
	pub monthly_volume: Option<String>,
	pub use_case: String,
}

/// `StartupApplicationModel.createResponse`.
#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct CreateResponse {
	pub id: String,
	pub status: String,
	#[serde(serialize_with = "ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `STARTUP_APPLICATION_APPROVED` payload (`StartupApplicationApprovedPayload`).
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedEvent {
	pub application_id: String,
	pub email: String,
	pub full_name: String,
	pub company: String,
}
