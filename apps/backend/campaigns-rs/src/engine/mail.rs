//! The mail service client (`lib/campaign/send-mail.ts`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::batch::parse_retry_after;

/// Mail trusts the internal secret and skips its API key scope check unless
/// told which key the send acts for (mail's `delegated-api-key.ts`).
pub const API_KEY_ID_HEADER: &str = "x-reloop-api-key-id";
pub const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";
pub const INTERNAL_USER_ID_HEADER: &str = "x-user-id";
pub const INTERNAL_ORG_ID_HEADER: &str = "x-organization-id";
/// Bounded so an in-flight send always finishes well before a recipient
/// left in `sending` counts as stale (`claim::SENDING_STALE`).
pub const MAIL_SEND_TIMEOUT: Duration = Duration::from_secs(60);
const USER_AGENT: &str = "reloop-campaigns/1.0";
/// Mail answers with a small JSON object; read no more than this of it.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Serialize)]
pub struct Tag {
	pub name: &'static str,
	pub value: String,
}

#[derive(Debug, Serialize)]
pub struct TemplateRef {
	pub id: String,
	pub variables: serde_json::Map<String, serde_json::Value>,
}

/// `POST /api/mail/v1/send` body.
#[derive(Debug, Serialize)]
pub struct MailBody {
	pub from: String,
	pub to: String,
	pub subject: String,
	pub html: String,
	pub text: String,
	pub tags: Vec<Tag>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub reply_to: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub headers: Option<serde_json::Map<String, serde_json::Value>>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template: Option<TemplateRef>,
}

/// Who the send acts for, and its dedupe key.
#[derive(Debug, Clone, Copy)]
pub struct MailAuth<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	/// API key that launched the send; mail then enforces its scope.
	pub api_key_id: Option<&'a str>,
	/// Same for every attempt at one recipient, so a retry is never
	/// delivered twice.
	pub idempotency_key: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MailResponse {
	id: Option<String>,
	message: Option<String>,
	why: Option<String>,
}

#[derive(Debug)]
pub struct MailSent {
	pub email_log_id: Option<String>,
}

#[derive(Debug)]
pub enum MailError {
	/// Mail answered with a non-2xx status.
	Rejected {
		status: u16,
		detail: String,
		retry_after_seconds: Option<u64>,
	},
	/// The request never reached mail (connection refused, DNS, ...), so
	/// nothing can have been sent.
	Unreachable(String),
	/// Timed out or broke after the request may have been delivered: mail
	/// may or may not have sent it.
	Ambiguous(String),
}

impl MailError {
	pub fn message(&self) -> String {
		match self {
			Self::Rejected { detail, .. } => detail.clone(),
			Self::Unreachable(detail) | Self::Ambiguous(detail) => detail.clone(),
		}
	}
}

impl std::error::Error for MailError {}

impl std::fmt::Display for MailError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(&self.message())
	}
}

pub fn headers(internal_secret: &str, auth: &MailAuth<'_>) -> Vec<(&'static str, String)> {
	let mut headers = vec![
		("content-type", "application/json".to_string()),
		("user-agent", USER_AGENT.to_string()),
		(INTERNAL_SECRET_HEADER, internal_secret.to_string()),
		(INTERNAL_USER_ID_HEADER, auth.user_id.to_string()),
		(INTERNAL_ORG_ID_HEADER, auth.organization_id.to_string()),
	];
	if let Some(key) = auth.api_key_id.filter(|k| !k.is_empty()) {
		headers.push((API_KEY_ID_HEADER, key.to_string()));
	}
	if let Some(key) = auth.idempotency_key.filter(|k| !k.is_empty()) {
		headers.push(("idempotency-key", key.to_string()));
	}
	headers
}

async fn read_capped(mut response: reqwest::Response) -> Vec<u8> {
	let mut body = Vec::new();
	while let Ok(Some(chunk)) = response.chunk().await {
		let room = MAX_RESPONSE_BYTES - body.len();
		body.extend_from_slice(&chunk[..chunk.len().min(room)]);
		if body.len() >= MAX_RESPONSE_BYTES {
			break;
		}
	}
	body
}

/// `sendCampaignMail`.
pub async fn send(
	http: &reqwest::Client,
	url: &str,
	internal_secret: &str,
	auth: &MailAuth<'_>,
	body: &MailBody,
) -> Result<MailSent, MailError> {
	let mut request = http.post(url).timeout(MAIL_SEND_TIMEOUT).json(body);
	for (name, value) in headers(internal_secret, auth) {
		request = request.header(name, value);
	}
	let response = match request.send().await {
		Ok(response) => response,
		Err(error) if error.is_connect() || error.is_builder() => {
			return Err(MailError::Unreachable(format!(
				"Mail API unreachable: {error}"
			)));
		}
		Err(error) => {
			return Err(MailError::Ambiguous(format!(
				"Mail API request failed: {error}"
			)));
		}
	};
	let status = response.status();
	let retry_after = response
		.headers()
		.get(reqwest::header::RETRY_AFTER)
		.and_then(|v| v.to_str().ok())
		.map(str::to_string);
	let payload: MailResponse =
		serde_json::from_slice(&read_capped(response).await).unwrap_or_default();
	if !status.is_success() {
		let detail = payload
			.message
			.filter(|m| !m.is_empty())
			.or(payload.why.filter(|w| !w.is_empty()))
			.unwrap_or_else(|| format!("Mail API returned {}", status.as_u16()));
		tracing::error!(
			status = status.as_u16(),
			detail,
			organization_id = auth.organization_id,
			"campaign mail send failed"
		);
		return Err(MailError::Rejected {
			status: status.as_u16(),
			detail,
			retry_after_seconds: parse_retry_after(retry_after.as_deref(), chrono::Utc::now()),
		});
	}
	Ok(MailSent {
		email_log_id: payload.id.filter(|id| !id.is_empty()),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn forwards_the_launching_key_and_an_idempotency_key() {
		let h = headers(
			"secret",
			&MailAuth {
				organization_id: "org_1",
				user_id: "user_1",
				api_key_id: Some("key_1"),
				idempotency_key: Some("campaign:cmp_1:crcp_1"),
			},
		);
		let get = |n: &str| h.iter().find(|(k, _)| *k == n).map(|(_, v)| v.as_str());
		assert_eq!(get("x-internal-secret"), Some("secret"));
		assert_eq!(get("x-user-id"), Some("user_1"));
		assert_eq!(get("x-organization-id"), Some("org_1"));
		assert_eq!(get("x-reloop-api-key-id"), Some("key_1"));
		assert_eq!(get("idempotency-key"), Some("campaign:cmp_1:crcp_1"));
	}

	#[test]
	fn omits_the_key_header_for_session_launches() {
		let h = headers(
			"secret",
			&MailAuth {
				organization_id: "org_1",
				user_id: "user_1",
				api_key_id: None,
				idempotency_key: None,
			},
		);
		assert!(!h.iter().any(|(k, _)| *k == "x-reloop-api-key-id"));
		assert!(!h.iter().any(|(k, _)| *k == "idempotency-key"));
	}

	#[test]
	fn body_matches_the_mail_api_shape() {
		let body = MailBody {
			from: "N <n@x.com>".into(),
			to: "a@b.com".into(),
			subject: "S".into(),
			html: "<p>h</p>".into(),
			text: "h".into(),
			tags: vec![Tag {
				name: "campaign",
				value: "cmp_1".into(),
			}],
			reply_to: None,
			headers: None,
			template: None,
		};
		assert_eq!(
			serde_json::to_value(&body).unwrap(),
			serde_json::json!({
				"from": "N <n@x.com>", "to": "a@b.com", "subject": "S", "html": "<p>h</p>",
				"text": "h", "tags": [{"name": "campaign", "value": "cmp_1"}]
			})
		);
	}
}
