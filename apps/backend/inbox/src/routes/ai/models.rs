//! Request bodies of `ai.routes.ts` and `MailModel.aiSubjectResponse`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::de;

/// `POST /v1/ai/subject` and `/v1/ai/update-subject` body.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubjectBody {
	#[serde(default, deserialize_with = "de::present")]
	pub text: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub body: Option<String>,
	/// Accepted and ignored, as in TS.
	#[allow(dead_code)]
	#[serde(default, deserialize_with = "de::present")]
	pub current_subject: Option<String>,
}

/// `MailModel.aiSubjectResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SubjectResponse {
	pub subject: String,
}

/// `from` of the compose body.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ComposeFrom {
	#[serde(default, deserialize_with = "de::present")]
	pub email: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub name: Option<String>,
}

/// `POST /v1/ai/compose` body.
#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ComposeBody {
	#[serde(default, deserialize_with = "de::present")]
	pub prompt: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub subject: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub to: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub cc: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub bcc: Option<Vec<String>>,
	#[serde(default, deserialize_with = "de::present")]
	pub tone: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub from: Option<ComposeFrom>,
}

/// `POST /v1/ai/reply` body.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReplyBody {
	/// `minLength: 1`.
	pub thread_id: String,
	#[serde(default, deserialize_with = "de::present")]
	pub tone: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub instruction: Option<String>,
}
