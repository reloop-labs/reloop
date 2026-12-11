//! Report and session shapes (`deliverability-test.types.ts`), in the TS
//! property order. Marks and scores serialize like `JSON.stringify` (`0`,
//! `-1.5`, `-1.2000000000000002`), so a report written here reads the same
//! as one the TS service wrote.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::super::temp_email_checker::js::js_number;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
	Pass,
	Warn,
	Fail,
	Info,
}

/// One check (`CheckItem`). `mark` is 0 or a negative deduction.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
	pub id: String,
	pub title: String,
	#[serde(serialize_with = "js_number")]
	pub mark: f64,
	pub status: CheckStatus,
	pub description: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub details: Option<Vec<String>>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub recommendations: Option<Vec<String>>,
}

impl CheckItem {
	pub fn new(
		id: impl Into<String>,
		title: impl Into<String>,
		mark: f64,
		status: CheckStatus,
		description: impl Into<String>,
	) -> Self {
		Self {
			id: id.into(),
			title: title.into(),
			mark,
			status,
			description: description.into(),
			details: None,
			recommendations: None,
		}
	}

	pub fn details(mut self, details: Vec<String>) -> Self {
		self.details = Some(details);
		self
	}

	pub fn recommendations(mut self, recommendations: Vec<String>) -> Self {
		self.recommendations = Some(recommendations);
		self
	}
}

/// One category (`CategoryResult`); `mark` is the capped sum (<= 0).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CategoryResult {
	pub id: String,
	pub title: String,
	#[serde(serialize_with = "js_number")]
	pub mark: f64,
	pub status: CheckStatus,
	pub items: Vec<CheckItem>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportFrom {
	pub address: String,
	pub name: String,
	pub domain: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportTo {
	pub address: String,
	pub name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Categories {
	pub signature: CategoryResult,
	pub blacklists: CategoryResult,
	pub content: CategoryResult,
	pub body: CategoryResult,
	pub links: CategoryResult,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
	#[serde(skip_serializing_if = "Option::is_none")]
	pub text: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub html_snippet: Option<String>,
	pub has_html: bool,
	pub has_text: bool,
	pub has_attachments: bool,
	pub attachment_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
	InboxReady,
	NeedsReview,
	HighRisk,
}

/// `DeliverabilityReport`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeliverabilityReport {
	/// 0.0 to 10.0, one decimal.
	#[serde(serialize_with = "js_number")]
	pub score: f64,
	pub grade: String,
	pub verdict: Verdict,
	pub verdict_label: String,
	pub summary: String,
	pub received_at: String,
	pub from: ReportFrom,
	pub to: ReportTo,
	pub subject: String,
	pub message_id: Option<String>,
	pub connecting_ip: Option<String>,
	/// First value of every header, keyed by lowercase name, in message order.
	#[schema(value_type = Object)]
	pub headers: OrderedHeaders,
	pub categories: Categories,
	pub preview: Preview,
}

/// A JS object's own string keys in their enumeration order.
#[derive(Debug, Clone, Default)]
pub struct OrderedHeaders(pub Vec<(String, String)>);

impl Serialize for OrderedHeaders {
	fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		use serde::ser::SerializeMap;
		let mut map = serializer.serialize_map(Some(self.0.len()))?;
		for (key, value) in &self.0 {
			map.serialize_entry(key, value)?;
		}
		map.end()
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
	Pending,
	Received,
	Expired,
	Error,
}

/// The session record at `tools:deliverability-test:<raw>` and
/// `tools:deliverability-test:test-<raw>`. The report is kept as JSON so a
/// record the TS service wrote passes through unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
	pub token: String,
	pub address: String,
	pub status: SessionStatus,
	pub created_at: String,
	pub expires_at: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub report: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

/// `CreateSessionResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionResponse {
	pub token: String,
	pub address: String,
	pub expires_at: String,
	pub poll_url: String,
}

/// `GetSessionResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GetSessionResponse {
	pub token: String,
	pub address: String,
	pub status: SessionStatus,
	pub created_at: String,
	pub expires_at: String,
	/// The `DeliverabilityReport` once the message was analyzed.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<DeliverabilityReport>)]
	pub report: Option<Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

/// The inject response (`IngestResult`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct IngestResult {
	pub success: bool,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub token: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

impl IngestResult {
	pub fn failed(error: impl Into<String>) -> Self {
		Self {
			success: false,
			token: None,
			error: Some(error.into()),
		}
	}
}
