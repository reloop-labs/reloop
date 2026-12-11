//! The `send_email` step runner (`handlers/automation/send-email-step.ts`):
//! resolve From/To/Subject/body, then `POST {BASE_URL}/api/mail/v1/send`
//! with the internal secret, acting as the automation's owner, with the
//! step run's `Idempotency-Key` and a 60 s timeout.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::{
	executor::{BoxFuture, Mailer, SendRequest, SendResult},
	limits::{GENERIC_STEP_ERROR, MAIL_SEND_TIMEOUT, StepError},
	resolve_email::{ResolvedStepEmail, resolve_step_email},
	vars::escape_html,
};

pub const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";
pub const INTERNAL_USER_ID_HEADER: &str = "x-user-id";
pub const INTERNAL_ORG_ID_HEADER: &str = "x-organization-id";
const USER_AGENT: &str = "reloop-workflow-automation/1.0";
/// Mail answers with a small JSON object; read no more than this of it.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

pub const UNREACHABLE: &str = "Couldn\u{2019}t reach the mail service.";
pub const SERVER_FAILED: &str =
	"The email couldn\u{2019}t be sent because of a problem on our side.";
pub const REJECTED: &str = "The mail service rejected this email.";
pub const NO_FROM: &str = "This step has no From address. Pick one in the editor.";

/// `{ name, value }` mail tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Tag {
	pub name: &'static str,
	pub value: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct TemplateRef {
	pub id: String,
	/// Always `{}`: mail fills the template's own defaults.
	pub variables: serde_json::Map<String, serde_json::Value>,
}

/// The `POST /api/mail/v1/send` body, fields in the TS order.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MailBody {
	pub from: String,
	pub to: String,
	pub subject: String,
	pub tags: Vec<Tag>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub template: Option<TemplateRef>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub html: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub text: Option<String>,
}

/// Builds the body from the resolved email; `Err` when it has no From.
pub fn build_body(req: &SendRequest, resolved: ResolvedStepEmail) -> Result<MailBody, StepError> {
	let Some(from) = resolved.from else {
		return Err(StepError::fatal(NO_FROM));
	};
	let subject = resolved.subject;
	let first_name = req
		.contact
		.first_name
		.as_deref()
		.filter(|n| !n.is_empty())
		.unwrap_or("there");
	let (template, html, text) = match req.node.template_id() {
		// The template is the body; HTML older steps kept isn't sent.
		Some(id) => (
			Some(TemplateRef {
				id: id.to_string(),
				variables: serde_json::Map::new(),
			}),
			None,
			None,
		),
		None => {
			let html = req
				.node
				.html
				.as_deref()
				.map(crate::js::js_trim)
				.filter(|h| !h.is_empty())
				.map(str::to_string)
				.unwrap_or_else(|| {
					format!(
						"<p>{}</p><p>Hi {},</p>",
						escape_html(&subject),
						escape_html(first_name)
					)
				});
			let text = req
				.node
				.text
				.as_deref()
				.map(crate::js::js_trim)
				.filter(|t| !t.is_empty())
				.map(str::to_string)
				.unwrap_or_else(|| format!("{subject}\n\nHi {first_name},"));
			(None, Some(html), Some(text))
		}
	};
	Ok(MailBody {
		from,
		to: resolved.to,
		subject,
		tags: req.tags.clone(),
		template,
		html,
		text,
	})
}

#[derive(Debug, Default, Deserialize)]
struct MailResponse {
	#[serde(default)]
	id: Option<serde_json::Value>,
	#[serde(default)]
	message: Option<serde_json::Value>,
	#[serde(default)]
	why: Option<serde_json::Value>,
}

fn text(value: Option<&serde_json::Value>) -> Option<&str> {
	value
		.and_then(serde_json::Value::as_str)
		.filter(|s| !s.is_empty())
}

/// Maps a non-2xx mail answer to what the run shows (`send-email-step.ts`):
/// 5xx is ours and retried; 4xx explains what to fix and is final, except
/// 429 which is retried.
pub fn rejection(status: u16, message: Option<&str>, why: Option<&str>) -> StepError {
	if status >= 500 {
		return StepError::retryable(SERVER_FAILED);
	}
	let parts: Vec<&str> = [message.map(|m| m.strip_suffix('.').unwrap_or(m)), why]
		.into_iter()
		.flatten()
		.filter(|p| !p.is_empty())
		.collect();
	let reason = if parts.is_empty() {
		REJECTED.to_string()
	} else {
		parts.join(". ")
	};
	StepError {
		message: reason,
		retryable: status == 429,
	}
}

/// The production [`Mailer`].
pub struct HttpMailer {
	http: reqwest::Client,
	url: String,
	internal_secret: String,
}

impl HttpMailer {
	pub fn new(http: reqwest::Client, base_url: &str, internal_secret: String) -> Self {
		let base = base_url.strip_suffix('/').unwrap_or(base_url);
		Self {
			http,
			url: format!("{base}/api/mail/v1/send"),
			internal_secret,
		}
	}

	#[cfg(test)]
	pub fn url(&self) -> &str {
		&self.url
	}

	/// The request headers (tests check them).
	pub fn headers(&self, req: &SendRequest) -> Vec<(&'static str, String)> {
		vec![
			("content-type", "application/json".into()),
			("user-agent", USER_AGENT.into()),
			("idempotency-key", req.idempotency_key.clone()),
			(INTERNAL_SECRET_HEADER, self.internal_secret.clone()),
			(INTERNAL_USER_ID_HEADER, req.user_id.clone()),
			(INTERNAL_ORG_ID_HEADER, req.organization_id.clone()),
		]
	}

	async fn send_inner(&self, db: &PgPool, req: &SendRequest) -> Result<SendResult, StepError> {
		let resolved = resolve_step_email(db, &req.organization_id, &req.node, &req.contact)
			.await
			.map_err(|error| {
				tracing::error!(error = %error, "automation send: resolving the email failed");
				StepError::retryable(GENERIC_STEP_ERROR)
			})?;
		let body = build_body(req, resolved)?;

		let mut request = self
			.http
			.post(&self.url)
			// A hung call must end well before the stale-step sweeper would
			// hand the step to another worker.
			.timeout(MAIL_SEND_TIMEOUT)
			.json(&body);
		for (name, value) in self.headers(req) {
			request = request.header(name, value);
		}
		let response = request.send().await.map_err(|error| {
			tracing::warn!(error = %error, "automation send: mail API unreachable");
			StepError::retryable(UNREACHABLE)
		})?;
		let status = response.status();
		let payload: MailResponse =
			serde_json::from_slice(&read_capped(response).await).unwrap_or_default();
		if !status.is_success() {
			let message = text(payload.message.as_ref());
			let why = text(payload.why.as_ref());
			tracing::error!(
				status = status.as_u16(),
				organization_id = %req.organization_id,
				"automation send email failed"
			);
			// Mail's message may name the recipient: debug only (RUST.md).
			tracing::debug!(
				detail = message.or(why).unwrap_or("(none)"),
				"automation send rejection"
			);
			return Err(rejection(status.as_u16(), message, why));
		}
		Ok(SendResult {
			email_log_id: text(payload.id.as_ref()).map(str::to_string),
		})
	}
}

impl Mailer for HttpMailer {
	fn send<'a>(
		&'a self,
		db: &'a PgPool,
		req: &'a SendRequest,
	) -> BoxFuture<'a, Result<SendResult, StepError>> {
		Box::pin(self.send_inner(db, req))
	}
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

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::engine::resolve_email::{SendEmailNodeData, StepContact};

	fn request(node: SendEmailNodeData) -> SendRequest {
		SendRequest {
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			contact: StepContact {
				email: "c@example.test".into(),
				first_name: None,
				last_name: None,
			},
			node,
			tags: vec![Tag {
				name: "automation",
				value: "auto_1".into(),
			}],
			idempotency_key: "automation:enr_1:astep_1".into(),
		}
	}

	fn resolved(from: Option<&str>) -> ResolvedStepEmail {
		ResolvedStepEmail {
			from: from.map(str::to_string),
			to: "c@example.test".into(),
			subject: "Hi <you>".into(),
			template_id: None,
			template_name: None,
			html: None,
		}
	}

	#[test]
	fn sends_the_idempotency_key_and_internal_headers() {
		let mailer = HttpMailer::new(reqwest::Client::new(), "https://x.test/", "secret".into());
		assert_eq!(mailer.url(), "https://x.test/api/mail/v1/send");
		let req = request(SendEmailNodeData::default());
		let headers = mailer.headers(&req);
		let get = |n: &str| {
			headers
				.iter()
				.find(|(k, _)| *k == n)
				.map(|(_, v)| v.as_str())
		};
		assert_eq!(get("idempotency-key"), Some("automation:enr_1:astep_1"));
		assert_eq!(get("x-internal-secret"), Some("secret"));
		assert_eq!(get("x-user-id"), Some("user_1"));
		assert_eq!(get("x-organization-id"), Some("org_1"));
	}

	#[test]
	fn template_steps_send_the_template_only() {
		let req = request(SendEmailNodeData {
			template_id: Some(" tpl_1 ".into()),
			html: Some("<p>old</p>".into()),
			..Default::default()
		});
		let body = build_body(&req, resolved(Some("a@b.c"))).unwrap();
		assert_eq!(
			serde_json::to_value(&body).unwrap(),
			json!({
				"from": "a@b.c", "to": "c@example.test", "subject": "Hi <you>",
				"tags": [{"name": "automation", "value": "auto_1"}],
				"template": {"id": "tpl_1", "variables": {}}
			})
		);
	}

	#[test]
	fn legacy_steps_get_a_default_body() {
		let req = request(SendEmailNodeData::default());
		let body = build_body(&req, resolved(Some("a@b.c"))).unwrap();
		assert_eq!(
			body.html.as_deref(),
			Some("<p>Hi &lt;you&gt;</p><p>Hi there,</p>")
		);
		assert_eq!(body.text.as_deref(), Some("Hi <you>\n\nHi there,"));
	}

	#[test]
	fn no_from_is_final() {
		let req = request(SendEmailNodeData::default());
		assert_eq!(
			build_body(&req, resolved(None)).unwrap_err(),
			StepError::fatal(NO_FROM)
		);
	}

	#[test]
	fn rejections_map_like_typescript() {
		assert_eq!(
			rejection(503, Some("db down"), None),
			StepError::retryable(SERVER_FAILED)
		);
		assert_eq!(
			rejection(422, Some("Domain not verified."), Some("Verify it first")),
			StepError::fatal("Domain not verified. Verify it first")
		);
		assert_eq!(rejection(400, None, None), StepError::fatal(REJECTED));
		assert!(rejection(429, Some("Slow down"), None).retryable);
	}
}
