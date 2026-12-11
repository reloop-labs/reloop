//! Bodies for the health check and the batch API (`healthPresentation`,
//! `emailHealthCheckResponse`, `batch*` in `model/tools.model.ts`). Field
//! order is the TS order. Everything stored in Redis also deserializes, so a
//! job written by either service polls the same.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::routes::tools::temp_email_checker::{
	js::js_number,
	models::{CheckResponse, CheckVerdict},
	score::CheckFlag,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
	Pass,
	Fail,
	Warn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum HealthState {
	Deliverable,
	Undeliverable,
	Risky,
	Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthReason {
	AcceptedEmail,
	RejectedEmail,
	NoMxRecords,
	DisposableDomain,
	InvalidSyntax,
	RoleBased,
	LowDeliverability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthAttributes {
	pub free: bool,
	pub role: bool,
	pub disposable: bool,
	pub accept_all: bool,
	pub tag: bool,
	pub numerical_characters: u32,
	pub alphabetical_characters: u32,
	pub unicode_symbols: u32,
	pub mailbox_full: bool,
	pub no_reply: bool,
	pub secure_email_gateway: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthMailServer {
	pub smtp_provider: Option<String>,
	pub mx_record: Option<String>,
	pub mx_records: Vec<String>,
	pub implicit_mx_record: bool,
	pub has_mx: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthPresentation {
	pub status: HealthStatus,
	/// One-line health summary derived from verdict and flags.
	pub summary: String,
	pub state: HealthState,
	#[schema(minimum = 0, maximum = 100)]
	pub score: u32,
	pub reason: HealthReason,
	pub user: String,
	pub domain: Option<String>,
	pub tag: Option<String>,
	pub attributes: HealthAttributes,
	pub mail_server: HealthMailServer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EmailHealthCheckResponse {
	#[serde(flatten)]
	pub check: CheckResponse,
	pub health: HealthPresentation,
}

/// `batchCreateBody`: `emails` or `file` (a CSV/TXT upload or its text).
#[derive(Debug, Deserialize, ToSchema)]
pub struct BatchCreateBody {
	#[schema(max_items = 1000)]
	pub emails: Option<Vec<String>>,
	/// CSV or plain-text list (max 512 KB), as a multipart file or a string.
	pub file: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
	Queued,
	Running,
	Done,
	Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchCreateResponse {
	pub token: String,
	pub status: JobStatus,
	pub poll_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchRowResult {
	pub email: String,
	pub row_number: u32,
	pub domain: Option<String>,
	pub verdict: CheckVerdict,
	pub is_valid_syntax: bool,
	pub is_disposable: bool,
	pub is_role_address: bool,
	pub is_free_provider: bool,
	pub mx_records: Vec<String>,
	#[serde(serialize_with = "js_number")]
	pub confidence: f64,
	#[serde(serialize_with = "js_number")]
	pub risk_score: f64,
	pub flags: Vec<CheckFlag>,
	pub health: HealthPresentation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
	pub total_uploaded: u32,
	pub total_unique: u32,
	pub duplicates_removed: u32,
	pub deliverable_count: u32,
	pub risky_count: u32,
	pub disposable_count: u32,
	pub invalid_count: u32,
	pub no_mx_count: u32,
	#[serde(serialize_with = "js_number")]
	pub avg_risk_score: f64,
	#[serde(serialize_with = "js_number")]
	pub healthy_pct: f64,
}

/// The job record at `tools:email-health-check:<token>`, which is also the
/// poll response (`EmailHealthJob` / `batchPollResponse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchJob {
	pub token: String,
	pub status: JobStatus,
	pub created_at: String,
	pub completed_at: Option<String>,
	pub total_uploaded: u32,
	pub total_unique: u32,
	pub duplicates_removed: u32,
	pub results: Vec<BatchRowResult>,
	pub summary: Option<BatchSummary>,
	pub error: Option<String>,
}
