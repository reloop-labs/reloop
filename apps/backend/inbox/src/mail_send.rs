//! `routes/messages/messages.helper.ts`: `proxySendToMailService` (POST
//! `${BASE_URL}/api/mail/v1/send` with the caller's `x-api-key` / cookie, or
//! the internal secret with `x-user-id` (`"system"` fallback) and
//! `x-organization-id` when neither is present; `User-Agent: ReloopInbox/1.0`;
//! the mail service's error passed through with its status), `addressKey`,
//! `replySubject`, `forwardSubject`, `replyThreadingHeaders`,
//! `mailboxForSender`.
//!
//! Used by the compose routes and the `pending-outbound` cron.

use std::{sync::LazyLock, time::Duration};

use regex::Regex;
use reloop_service::{ApiError, ApiResult, scope::js_trim};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::{config::SERVICE_USER_AGENT, js::slice16_lossy, state::AppState};

/// `fetch` had no timeout in TS; sends carrying attachments can take a while,
/// so the shared client's 10 s default is lifted for this call.
const MAIL_SEND_TIMEOUT: Duration = Duration::from_secs(300);

/// `SendFromInboxParams`. Fields the TS type marked optional (and the ones a
/// queued payload may lack) are `None` when `undefined`; values are passed
/// to the mail service as they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SendFromInbox {
	pub mailbox_id: String,
	pub organization_id: String,
	pub user_id: Option<String>,
	/// The API key the caller authenticated with (`ctx.apiKeyId`, or the
	/// queued `payload.apiKeyId`). Sent as `x-reloop-api-key-id` when the
	/// internal secret is used, so the mail service re-checks the key's
	/// sender scope on the final From (not in TS; see the README).
	pub api_key_id: Option<String>,
	pub to: Option<Value>,
	pub subject: Option<Value>,
	pub text: Option<Value>,
	pub html: Option<Value>,
	pub cc: Option<Value>,
	pub bcc: Option<Value>,
	pub thread_id: Option<Value>,
	pub headers: Option<Value>,
	pub attachments: Option<Value>,
}

/// The body sent to the mail service, in the TS key order; `undefined`
/// values are dropped.
#[derive(Debug, Serialize)]
struct SendBody<'a> {
	from: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	to: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	subject: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	text: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	html: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	cc: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	bcc: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	thread_id: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	headers: Option<&'a Value>,
	#[serde(skip_serializing_if = "Option::is_none")]
	attachments: Option<&'a Value>,
}

/// A failed `proxySendToMailService`. `Api` is a deliberate error
/// (`createError`); `Unexpected` is anything else (database, network, a
/// non-JSON success body), which the API answers with a generic 500 and the
/// cron stores as the error message.
#[derive(Debug)]
pub enum MailSendError {
	Api(ApiError),
	Unexpected(String),
}

impl MailSendError {
	/// `error.message`, as the cron stores it.
	pub fn message(&self) -> String {
		match self {
			Self::Api(error) => error.body.message.clone(),
			Self::Unexpected(message) => message.clone(),
		}
	}
}

impl From<MailSendError> for ApiError {
	fn from(error: MailSendError) -> Self {
		match error {
			MailSendError::Api(mut error) => {
				error.body.message = readable_message(&error.body.message);
				error
			}
			MailSendError::Unexpected(message) => ApiError::internal(message),
		}
	}
}

/// `apiErrorsPlugin`'s `readableMessage`: a message that looks like JSON is
/// replaced by its `summary` / `errors[0].summary` / `message`, else
/// `Request failed`. Only the HTTP answer goes through it; the cron stores
/// the raw message, as in TS.
pub fn readable_message(message: &str) -> String {
	if !js_trim(message).starts_with('{') {
		return message.to_string();
	}
	if let Ok(json) = serde_json::from_str::<Value>(message) {
		if let Some(summary) = json.get("summary").and_then(Value::as_str) {
			return summary.to_string();
		}
		if let Some(summary) = json
			.get("errors")
			.and_then(|e| e.get(0))
			.and_then(|e| e.get("summary"))
			.and_then(Value::as_str)
		{
			return summary.to_string();
		}
		if let Some(inner) = json.get("message").and_then(Value::as_str)
			&& !inner.starts_with('{')
		{
			return inner.to_string();
		}
	}
	"Request failed".to_string()
}

#[derive(sqlx::FromRow)]
struct SenderMailbox {
	email: String,
	display_name: Option<String>,
	status: String,
}

/// `createError({ status: response.status as 500, ... })` as
/// `apiErrorsPlugin` answered it: statuses outside 400..599 became 500.
pub(crate) fn passthrough_status(status: u16) -> u16 {
	if (400..600).contains(&status) {
		status
	} else {
		500
	}
}

/// `parsed.<key>` when it is truthy; non-string truthy values are
/// stringified (the TS code passed them along to `createError`).
pub(crate) fn truthy_field(parsed: &Value, key: &str) -> Option<String> {
	match parsed.get(key)? {
		Value::String(s) if !s.is_empty() => Some(s.clone()),
		Value::String(_) | Value::Null | Value::Bool(false) => None,
		Value::Number(n) if n.as_f64() == Some(0.0) => None,
		other => Some(other.to_string()),
	}
}

/// The error thrown for a non-2xx mail service answer: its own
/// `message` / `why` / `fix` when the body is JSON, else the body text.
pub fn mail_service_error(status: u16, error_body: &str) -> ApiError {
	let mut message = format!("Mail service returned {status}");
	let mut why = message.clone();
	let mut fix = "Try again in a moment. If it keeps failing, contact support.".to_string();
	match serde_json::from_str::<Value>(error_body) {
		// `null.message` threw inside the try, like a parse error.
		Ok(Value::Null) | Err(_) => {
			if !error_body.is_empty() {
				message = slice16_lossy(error_body, 500);
				why = message.clone();
			}
		}
		Ok(parsed) => {
			let p_message = truthy_field(&parsed, "message");
			let p_why = truthy_field(&parsed, "why");
			let p_fix = truthy_field(&parsed, "fix");
			message = p_message
				.clone()
				.or_else(|| p_why.clone())
				.unwrap_or(message);
			why = p_why.or(p_message).unwrap_or(why);
			fix = p_fix.unwrap_or(fix);
		}
	}
	ApiError::new(passthrough_status(status), message)
		.why(why)
		.fix(fix)
}

/// `proxySendToMailService`: send from the mailbox through the mail
/// service, authenticated as the caller (`x-api-key` / cookie), or with the
/// internal secret when neither is given (scheduled sends). Returns the mail
/// service's JSON as is.
pub async fn proxy_send_to_mail_service(
	state: &AppState,
	params: &SendFromInbox,
	api_key: &str,
	cookie: Option<&str>,
) -> Result<Value, MailSendError> {
	let mbx: Option<SenderMailbox> = sqlx::query_as(
		"SELECT email, display_name, status::text AS status FROM mailbox \
		 WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(&params.mailbox_id)
	.bind(&params.organization_id)
	.fetch_optional(&state.db)
	.await
	.map_err(|e| MailSendError::Unexpected(e.to_string()))?;

	let Some(mbx) = mbx else {
		return Err(MailSendError::Api(
			ApiError::new(404, "Mailbox not found")
				.why(format!("Mailbox {} was not found", params.mailbox_id))
				.fix("Verify the mailbox ID"),
		));
	};

	if mbx.status != "active" {
		let suspended = mbx.status == "suspended";
		return Err(MailSendError::Api(
			ApiError::new(
				403,
				if suspended {
					"Inbox suspended"
				} else {
					"Inbox disabled"
				},
			)
			.why(if suspended {
				format!(
					"Mailbox {} is over your plan's inbox limit and was suspended",
					mbx.email
				)
			} else {
				format!("Mailbox {} is disabled", mbx.email)
			})
			.fix(if suspended {
				"Upgrade your plan or remove another inbox to re-enable it"
			} else {
				"Enable the inbox before sending from it"
			}),
		));
	}

	let from = match mbx.display_name.as_deref() {
		Some(name) if !name.is_empty() => format!("{name} <{}>", mbx.email),
		_ => mbx.email.clone(),
	};

	let body = SendBody {
		from,
		to: params.to.as_ref(),
		subject: params.subject.as_ref(),
		text: params.text.as_ref(),
		html: params.html.as_ref(),
		cc: params.cc.as_ref(),
		bcc: params.bcc.as_ref(),
		thread_id: params.thread_id.as_ref(),
		headers: params.headers.as_ref(),
		attachments: params.attachments.as_ref(),
	};

	let url = state.config.mail_send_url();
	tracing::info!(url = %url, "[INBOX] Proxying send to mail service");

	let mut request = state
		.http
		.post(&url)
		.timeout(MAIL_SEND_TIMEOUT)
		.header("Content-Type", "application/json")
		// Mail service requires a non-empty User-Agent (requireUserAgentPlugin).
		.header("User-Agent", SERVICE_USER_AGENT);
	for (name, value) in auth_headers(params, api_key, cookie, &state.config.internal_secret) {
		request = request.header(name, value);
	}

	let body = serde_json::to_vec(&body).map_err(|e| MailSendError::Unexpected(e.to_string()))?;
	let response = request
		.body(body)
		.send()
		.await
		.map_err(|e| MailSendError::Unexpected(e.to_string()))?;

	let status = response.status();
	if !status.is_success() {
		let bytes = response.bytes().await.unwrap_or_default();
		let error_body = String::from_utf8_lossy(&bytes);
		tracing::error!(
			status = status.as_u16(),
			body = %error_body,
			"[INBOX] Mail service error"
		);
		// Pass the mail service's own explanation through unchanged.
		return Err(MailSendError::Api(mail_service_error(
			status.as_u16(),
			&error_body,
		)));
	}

	let bytes = response
		.bytes()
		.await
		.map_err(|e| MailSendError::Unexpected(e.to_string()))?;
	serde_json::from_slice(&bytes).map_err(|e| MailSendError::Unexpected(e.to_string()))
}

/// The auth headers of the mail service call: the caller's `x-api-key` /
/// cookie, or the internal secret with `x-user-id` (`"system"` fallback) and
/// `x-organization-id` when neither is present. On that internal fallback the
/// caller's API key id goes along as `x-reloop-api-key-id` so the mail
/// service still applies the key's sender scope (TS sent none, which let a
/// scoped key send as any verified address via Bearer auth, scheduled or
/// undo-window sends).
fn auth_headers(
	params: &SendFromInbox,
	api_key: &str,
	cookie: Option<&str>,
	internal_secret: &str,
) -> Vec<(&'static str, String)> {
	let mut headers = Vec::new();
	if !api_key.is_empty() {
		headers.push(("x-api-key", api_key.to_string()));
	}
	let cookie = cookie.filter(|c| !c.is_empty());
	if let Some(cookie) = cookie {
		headers.push(("cookie", cookie.to_string()));
	}
	if api_key.is_empty() && cookie.is_none() {
		// Internal auth requires x-user-id; prefer the composer. "system" is
		// auth-only and must not be written to email_log.user_id (FK to user).
		headers.push(("x-internal-secret", internal_secret.to_string()));
		headers.push((
			"x-user-id",
			params.user_id.as_deref().unwrap_or("system").to_string(),
		));
		headers.push(("x-organization-id", params.organization_id.clone()));
		if let Some(key_id) = params.api_key_id.as_deref().filter(|k| !k.is_empty()) {
			headers.push(("x-reloop-api-key-id", key_id.to_string()));
		}
	}
	headers
}

/// The first `<...>` of an address header, else the value; trimmed and
/// lowercased.
fn bare_lower(value: &str) -> String {
	static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^>]+)>").expect("regex"));
	let inner = ANGLE
		.captures(value)
		.and_then(|c| c.get(1))
		.map_or(value, |m| m.as_str());
	js_trim(inner).to_lowercase()
}

/// `addressKey`: bare lowercased address with any `+tag` dropped, for "is
/// this us?" checks.
pub fn address_key(value: &str) -> String {
	let bare = bare_lower(value);
	let Some(at) = bare.rfind('@') else {
		return bare;
	};
	let local = bare[..at].split('+').next().unwrap_or_default();
	format!("{local}{}", &bare[at..])
}

/// `replySubject`: `Re: Hi` stays as is; `RE: Hi` is not prefixed again.
pub fn reply_subject(subject: &str) -> String {
	static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^re:").expect("regex"));
	if RE.is_match(js_trim(subject)) {
		subject.to_string()
	} else {
		format!("Re: {subject}")
	}
}

/// `forwardSubject`.
pub fn forward_subject(subject: &str) -> String {
	static FWD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(fwd?|fw):").expect("regex"));
	if FWD.is_match(js_trim(subject)) {
		subject.to_string()
	} else {
		format!("Fwd: {subject}")
	}
}

/// `replyThreadingHeaders`: In-Reply-To + References so every client threads
/// the reply (RFC 5322 §3.6.4). `references` is whatever was stored; only
/// non-empty strings of an array count.
pub fn reply_threading_headers(
	message_id: Option<&str>,
	references: Option<&Value>,
) -> Option<Value> {
	let message_id = message_id.filter(|id| !id.is_empty())?;
	let refs: Vec<&str> = match references {
		Some(Value::Array(items)) => items
			.iter()
			.filter_map(Value::as_str)
			.filter(|r| !r.is_empty())
			.collect(),
		_ => Vec::new(),
	};
	let mut chain: Vec<&str> = refs.into_iter().filter(|r| *r != message_id).collect();
	chain.push(message_id);
	let mut headers = Map::new();
	headers.insert("In-Reply-To".into(), Value::String(message_id.to_string()));
	headers.insert("References".into(), Value::String(chain.join(" ")));
	Some(Value::Object(headers))
}

/// `mailboxForSender`: the mailbox that sent an outbound log. Matches the
/// bare address, case-insensitive. Never falls back to another mailbox: that
/// would send from an address the user did not pick (and possibly one their
/// API key may not use).
pub async fn mailbox_for_sender(
	db: &PgPool,
	organization_id: &str,
	from_email: &str,
) -> ApiResult<String> {
	let address = bare_lower(from_email);
	let id: Option<String> = sqlx::query_scalar(
		"SELECT id FROM mailbox WHERE organization_id = $1 AND lower(email) = $2 LIMIT 1",
	)
	.bind(organization_id)
	.bind(&address)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)?;
	id.ok_or_else(|| {
		ApiError::new(400, "No inbox for this sender")
			.why(format!(
				"{address} is not an inbox in your organization, so there is no address to reply from"
			))
			.fix("Reply from the inbox that sent the message, or create an inbox for this address")
	})
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn address_key_drops_name_case_and_plus_tag() {
		assert_eq!(address_key("Bot <Bot+x@Acme.com>"), "bot@acme.com");
		assert_eq!(address_key("  a@b.com "), "a@b.com");
		assert_eq!(address_key("no-at"), "no-at");
		assert_eq!(address_key("a+b+c@d.io"), "a@d.io");
		assert_eq!(address_key("<>x@y.z"), "<>x@y.z");
	}

	#[test]
	fn subjects_are_prefixed_once() {
		assert_eq!(reply_subject("Hi"), "Re: Hi");
		assert_eq!(reply_subject("RE: Hi"), "RE: Hi");
		assert_eq!(reply_subject("  re:Hi"), "  re:Hi");
		assert_eq!(reply_subject(""), "Re: ");
		assert_eq!(forward_subject("Hi"), "Fwd: Hi");
		assert_eq!(forward_subject("FW: Hi"), "FW: Hi");
		assert_eq!(forward_subject("fwd: Hi"), "fwd: Hi");
		assert_eq!(forward_subject("Fwx: Hi"), "Fwd: Fwx: Hi");
	}

	#[test]
	fn threading_headers_chain_references() {
		assert_eq!(reply_threading_headers(None, None), None);
		assert_eq!(reply_threading_headers(Some(""), None), None);
		let headers =
			reply_threading_headers(Some("<m2>"), Some(&json!(["<m1>", "", 3, "<m2>"]))).unwrap();
		assert_eq!(
			serde_json::to_string(&headers).unwrap(),
			r#"{"In-Reply-To":"<m2>","References":"<m1> <m2>"}"#
		);
		let alone = reply_threading_headers(Some("<m>"), Some(&json!("x"))).unwrap();
		assert_eq!(alone["References"], "<m>");
	}

	#[test]
	fn internal_fallback_carries_the_api_key_id() {
		let params = SendFromInbox {
			organization_id: "org_1".into(),
			user_id: Some("user_1".into()),
			api_key_id: Some("key_1".into()),
			..SendFromInbox::default()
		};
		let internal = auth_headers(&params, "", None, "s3cret");
		assert_eq!(
			internal,
			vec![
				("x-internal-secret", "s3cret".to_string()),
				("x-user-id", "user_1".to_string()),
				("x-organization-id", "org_1".to_string()),
				("x-reloop-api-key-id", "key_1".to_string()),
			]
		);

		// The caller's own credentials go through as before.
		let keyed = auth_headers(&params, "rl_abc", Some(""), "s3cret");
		assert_eq!(keyed, vec![("x-api-key", "rl_abc".to_string())]);
		let session = auth_headers(&params, "", Some("a=b"), "s3cret");
		assert_eq!(session, vec![("cookie", "a=b".to_string())]);

		// Session / system sends: no key id, "system" when no user.
		let system = SendFromInbox {
			organization_id: "org_1".into(),
			api_key_id: Some(String::new()),
			..SendFromInbox::default()
		};
		let headers = auth_headers(&system, "", None, "s3cret");
		assert!(headers.contains(&("x-user-id", "system".to_string())));
		assert!(!headers.iter().any(|(k, _)| *k == "x-reloop-api-key-id"));
	}

	#[test]
	fn mail_service_errors_pass_through() {
		let e = mail_service_error(422, r#"{"message":"Bad","why":"Because","fix":"Do this"}"#);
		assert_eq!(e.status.as_u16(), 422);
		assert_eq!(e.body.message, "Bad");
		assert_eq!(e.body.why.as_deref(), Some("Because"));
		assert_eq!(e.body.fix.as_deref(), Some("Do this"));

		let only_why = mail_service_error(403, r#"{"why":"Nope"}"#);
		assert_eq!(only_why.body.message, "Nope");
		assert_eq!(only_why.body.why.as_deref(), Some("Nope"));
		assert_eq!(
			only_why.body.fix.as_deref(),
			Some("Try again in a moment. If it keeps failing, contact support.")
		);

		let text = mail_service_error(502, "Bad Gateway");
		assert_eq!(text.body.message, "Bad Gateway");
		assert_eq!(text.body.why.as_deref(), Some("Bad Gateway"));

		let empty = mail_service_error(503, "");
		assert_eq!(empty.body.message, "Mail service returned 503");

		let long = mail_service_error(500, &"x".repeat(900));
		assert_eq!(long.body.message.len(), 500);

		let truncated: ApiError = MailSendError::Api(mail_service_error(500, "{not json")).into();
		assert_eq!(truncated.body.message, "Request failed");
		assert_eq!(truncated.body.why.as_deref(), Some("{not json"));

		let redirect = mail_service_error(304, "{}");
		assert_eq!(redirect.status.as_u16(), 500);
		assert_eq!(redirect.body.message, "Mail service returned 304");
	}
}
