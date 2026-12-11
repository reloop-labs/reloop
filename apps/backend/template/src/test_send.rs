//! `POST /v1/{id}/test`: one send of a template through the mail service
//! (`test-template.controllers.ts`), so it uses the organization's verified
//! domains and credits.
//!
//! The hop to mail carries the internal secret, which mail exempts from its
//! API key scope check and rate limits. So, as in TS since 8c323f1ba:
//! - a restricted API key's scope is checked here (403 for a sender outside
//!   it) and the key id is forwarded as `x-reloop-api-key-id`, so mail
//!   applies the key's scope and limits too (as campaigns-rs does);
//! - test sends are limited per organization here (30 per hour by default).
//!
//! The steps run in the TS order, so the same input fails the same way:
//! template (404) → sender (400) → key scope (403) → limit (429/503) → HTML
//! (400) → mail.

use std::time::Duration;

use reloop_service::{
	ApiResult,
	auth::{AuthContext, AuthType},
	scope::SenderScope,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
	errors,
	models::{SuccessResponse, TemplateRow, TestTemplateBody},
	rate_limit::{self, CounterStore, Rule},
	variables::{JsObject, fill_triple_brace_vars, js_string, sender_address},
};

/// Tells mail which API key the caller used (contract with mail's
/// `delegated-api-key.ts`).
pub const API_KEY_ID_HEADER: &str = "x-reloop-api-key-id";
pub const INTERNAL_SECRET_HEADER: &str = "x-internal-secret";
pub const INTERNAL_USER_ID_HEADER: &str = "x-user-id";
pub const INTERNAL_ORG_ID_HEADER: &str = "x-organization-id";
const USER_AGENT: &str = "reloop-template/1.0";
/// TS had no timeout; a stuck mail service must not hold the request forever.
pub const MAIL_TIMEOUT: Duration = Duration::from_secs(30);
/// Mail answers with a small JSON object; read no more than this of it.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// Where the reserved unsubscribe variables point in a test send.
const TEST_UNSUBSCRIBE_URL: &str = "https://reloop.sh/unsubscribe";

/// What the send needs from Postgres and Redis; swapped in tests.
pub trait TestSendSource: Send + Sync {
	fn template(
		&self,
		id: &str,
		organization_id: &str,
	) -> impl Future<Output = ApiResult<Option<TemplateRow>>> + Send;
	fn latest_html(
		&self,
		template_id: &str,
	) -> impl Future<Output = ApiResult<Option<String>>> + Send;
	fn api_key_scope(
		&self,
		api_key_id: &str,
	) -> impl Future<Output = ApiResult<SenderScope>> + Send;
}

/// Where and how to reach mail.
pub struct MailTarget<'a> {
	pub http: &'a reqwest::Client,
	/// `.../api/mail/v1/send`.
	pub url: &'a str,
	pub internal_secret: &'a str,
}

pub struct Limits {
	pub org_max: i64,
	pub window_seconds: i64,
}

/// `POST /api/mail/v1/send` body.
#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct MailBody {
	pub from: String,
	pub to: String,
	pub subject: String,
	pub html: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub reply_to: Option<String>,
	pub tags: Vec<Tag>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub struct Tag {
	pub name: String,
	pub value: String,
}

/// JS `a || b` for optional strings: empty counts as missing.
fn or_else<'a>(value: Option<&'a str>, fallback: Option<&'a str>) -> Option<&'a str> {
	value
		.filter(|v| !v.is_empty())
		.or(fallback.filter(|v| !v.is_empty()))
}

/// The API key whose scope applies: TS checks `authType === "apikey"`.
fn caller_api_key(ctx: &AuthContext) -> Option<&str> {
	(ctx.auth_type == AuthType::Apikey)
		.then_some(ctx.api_key_id.as_deref())
		.flatten()
		.filter(|id| !id.is_empty())
}

/// Reserved variables, then the template's defaults, then the caller's
/// (non-empty) values, each overriding the last.
pub fn merged_variables(
	template_variables: Option<&Value>,
	to: &str,
	input: Option<&serde_json::Map<String, Value>>,
) -> JsObject {
	let mut vars = JsObject::default();
	for (key, value) in [
		("FIRST_NAME", "John"),
		("LAST_NAME", "Doe"),
		("EMAIL", to),
		("UNSUBSCRIBE_URL", TEST_UNSUBSCRIBE_URL),
		// What the editor's Footer and unsubscribe link insert.
		("unsubscribe_url", TEST_UNSUBSCRIBE_URL),
	] {
		vars.set(key, value.to_string());
	}
	for variable in template_variables
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
	{
		// `v.name` truthy, `v.defaultValue` neither undefined nor null.
		let Some(entry) = variable.as_object() else {
			continue;
		};
		let Some(name) = entry
			.get("name")
			.and_then(Value::as_str)
			.filter(|n| !n.is_empty())
		else {
			continue;
		};
		match entry.get("defaultValue") {
			None | Some(Value::Null) => {}
			Some(value) => vars.set(name, js_string(value)),
		}
	}
	for (key, value) in input.into_iter().flatten() {
		match value {
			Value::Null => {}
			Value::String(s) if s.is_empty() => {}
			value => vars.set(key, js_string(value)),
		}
	}
	vars
}

/// The request headers for mail.
pub fn mail_headers(
	internal_secret: &str,
	user_id: &str,
	organization_id: &str,
	api_key_id: Option<&str>,
) -> Vec<(&'static str, String)> {
	let mut headers = vec![
		("content-type", "application/json".to_string()),
		("user-agent", USER_AGENT.to_string()),
		(INTERNAL_SECRET_HEADER, internal_secret.to_string()),
		(INTERNAL_USER_ID_HEADER, user_id.to_string()),
		(INTERNAL_ORG_ID_HEADER, organization_id.to_string()),
	];
	if let Some(key) = api_key_id {
		headers.push((API_KEY_ID_HEADER, key.to_string()));
	}
	headers
}

#[derive(Debug, Default, Deserialize)]
struct MailError {
	message: Option<Value>,
	why: Option<Value>,
	fix: Option<Value>,
}

/// A non-empty string field of mail's error body.
fn text(value: Option<Value>) -> Option<String> {
	match value {
		Some(Value::String(s)) if !s.is_empty() => Some(s),
		_ => None,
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

/// The 400 for a mail rejection: mail's own `why` (else its message, else
/// the status) and `fix`.
pub fn rejection(status: u16, body: &[u8]) -> reloop_service::ApiError {
	let payload: MailError = serde_json::from_slice(body).unwrap_or_default();
	let fix = text(payload.fix);
	let why = text(payload.why)
		.or_else(|| text(payload.message))
		.unwrap_or_else(|| format!("Mail service returned status {status}"));
	errors::test_failed(why, fix.as_deref())
}

async fn post_to_mail(
	target: &MailTarget<'_>,
	headers: Vec<(&'static str, String)>,
	body: &MailBody,
) -> ApiResult<()> {
	let mut request = target
		.http
		.post(target.url)
		.timeout(MAIL_TIMEOUT)
		.json(body);
	for (name, value) in headers {
		request = request.header(name, value);
	}
	let response = request.send().await.map_err(|error| {
		// The transport error names the internal mail URL; log it, don't
		// return it.
		tracing::error!(error = %error, "Failed to send template test email");
		errors::test_failed(
			"Could not reach the mail service.",
			Some("Check that the sender domain is verified and you have sufficient email credits."),
		)
	})?;
	let status = response.status();
	if status.is_success() {
		return Ok(());
	}
	let error = rejection(status.as_u16(), &read_capped(response).await);
	tracing::error!(
		status = status.as_u16(),
		why = error.body.why.as_deref().unwrap_or_default(),
		"Template test email send failed via mail service"
	);
	Err(error)
}

/// `sendTestEmail`.
pub async fn send_test_email(
	source: &impl TestSendSource,
	counters: &impl CounterStore,
	limits: &Limits,
	target: &MailTarget<'_>,
	ctx: &AuthContext,
	template_id: &str,
	body: TestTemplateBody,
) -> ApiResult<SuccessResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let template = source
		.template(template_id, organization_id)
		.await?
		.ok_or_else(|| errors::not_found(template_id))?;

	let Some(from) =
		or_else(body.from_email.as_deref(), template.from_email.as_deref()).map(str::to_string)
	else {
		return Err(errors::test_failed(
			"Sender email is required to send a test email. Configure it in template details.",
			Some("Go to the template editor details and set a valid From Email."),
		));
	};

	let api_key_id = caller_api_key(ctx);
	if let Some(key) = api_key_id {
		let scope = source.api_key_scope(key).await?;
		if !scope.allows_address(sender_address(&from)) {
			return Err(errors::sender_not_allowed(&from));
		}
	}

	rate_limit::enforce(
		counters,
		"test email",
		&[Rule {
			key: format!("test-send:org:{organization_id}"),
			max: limits.org_max,
			window_seconds: limits.window_seconds,
		}],
	)
	.await?;

	let subject = or_else(body.subject.as_deref(), template.subject.as_deref())
		.unwrap_or("Test Email")
		.to_string();
	let html = match body.html.filter(|h| !h.is_empty()) {
		Some(html) => Some(html),
		None => source.latest_html(template_id).await?,
	}
	.filter(|h| !h.is_empty());
	let Some(html) = html else {
		return Err(errors::test_failed(
			"Template HTML content is empty. Add content to the template before testing.",
			Some("Add some content using the editor, or save a draft first."),
		));
	};

	// Filled the way a real send fills them: escaped in the HTML body, raw
	// in the subject.
	let vars = merged_variables(
		template.variables.as_ref(),
		&body.to,
		body.variables.as_ref(),
	);
	let subject = fill_triple_brace_vars(&subject, &vars, false);
	// Up to a few hundred passes over up to 5 MB of HTML: off the async
	// workers.
	let html = tokio::task::spawn_blocking(move || fill_triple_brace_vars(&html, &vars, true))
		.await
		.map_err(reloop_service::ApiError::internal)?;
	let mail = MailBody {
		from,
		subject,
		html,
		to: body.to,
		reply_to: template.reply_to.clone().filter(|r| !r.is_empty()),
		tags: vec![
			Tag {
				name: "template".into(),
				value: template_id.to_string(),
			},
			Tag {
				name: "test".into(),
				value: "true".into(),
			},
		],
	};
	let user_id = if ctx.user_id.is_empty() {
		template.created_by_user_id.as_str()
	} else {
		ctx.user_id.as_str()
	};
	tracing::info!(
		template_id,
		organization_id,
		user_id,
		"Sending template test email via mail service"
	);
	let headers = mail_headers(target.internal_secret, user_id, organization_id, api_key_id);
	post_to_mail(target, headers, &mail).await?;
	Ok(SuccessResponse { success: true })
}

#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use axum::{Json, Router, http::HeaderMap, routing::post};
	use chrono::NaiveDateTime;
	use reloop_service::{ApiError, scope::ScopeEntry};
	use serde_json::json;

	use super::*;
	use crate::rate_limit::tests::MemoryCounters;

	fn template() -> TemplateRow {
		TemplateRow {
			id: "tpl_123".into(),
			name: "Welcome Email".into(),
			slug: "welcome-email".into(),
			description: None,
			subject: Some("Hello {{{FIRST_NAME}}}".into()),
			from_email: Some("team@verified.com".into()),
			reply_to: Some("reply@verified.com".into()),
			preview_text: None,
			organization_id: "org_abc".into(),
			created_by_user_id: "usr_xyz".into(),
			status: "draft".into(),
			content: json!([]),
			variables: Some(json!([])),
			current_version: Some(1),
			thumbnail_url: None,
			is_default: false,
			deleted_at: None,
			created_at: NaiveDateTime::default(),
			updated_at: NaiveDateTime::default(),
		}
	}

	struct Source {
		template: Option<TemplateRow>,
		latest_html: Option<String>,
		scope: SenderScope,
	}

	impl TestSendSource for Source {
		async fn template(&self, _: &str, _: &str) -> ApiResult<Option<TemplateRow>> {
			Ok(self.template.clone())
		}
		async fn latest_html(&self, _: &str) -> ApiResult<Option<String>> {
			Ok(self.latest_html.clone())
		}
		async fn api_key_scope(&self, _: &str) -> ApiResult<SenderScope> {
			Ok(self.scope.clone())
		}
	}

	fn source() -> Source {
		Source {
			template: Some(template()),
			latest_html: Some("<p>Welcome {{{FIRST_NAME}}} to {{{COMPANY}}}</p>".into()),
			scope: SenderScope::All,
		}
	}

	#[derive(Clone, Default)]
	struct Captured {
		calls: Arc<Mutex<Vec<(HeaderMap, MailBody)>>>,
	}

	/// A stand-in mail service answering `status` with `reply`.
	async fn mail_server(status: u16, reply: Value) -> (String, Captured) {
		let captured = Captured::default();
		let calls = captured.calls.clone();
		let app = Router::new().route(
			"/api/mail/v1/send",
			post(move |headers: HeaderMap, Json(body): Json<MailBody>| {
				let calls = calls.clone();
				let reply = reply.clone();
				async move {
					calls.lock().unwrap().push((headers, body));
					(
						axum::http::StatusCode::from_u16(status).unwrap(),
						Json(reply),
					)
				}
			}),
		);
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
		(format!("http://{addr}/api/mail/v1/send"), captured)
	}

	fn ctx(auth_type: AuthType) -> AuthContext {
		AuthContext {
			user_id: "usr_operator".into(),
			organization_id: Some("org_abc".into()),
			platform_role: None,
			auth_type,
			api_key_id: (auth_type == AuthType::Apikey).then(|| "key_1".to_string()),
		}
	}

	fn body(value: Value) -> TestTemplateBody {
		serde_json::from_value(value).unwrap()
	}

	const LIMITS: Limits = Limits {
		org_max: 30,
		window_seconds: 3600,
	};

	async fn send(
		source: &Source,
		counters: &MemoryCounters,
		url: &str,
		ctx: &AuthContext,
		input: Value,
	) -> ApiResult<SuccessResponse> {
		let http = reqwest::Client::new();
		let target = MailTarget {
			http: &http,
			url,
			internal_secret: "secret",
		};
		send_test_email(
			source,
			counters,
			&LIMITS,
			&target,
			ctx,
			"tpl_123",
			body(input),
		)
		.await
	}

	fn header<'h>(headers: &'h HeaderMap, name: &str) -> Option<&'h str> {
		headers.get(name).and_then(|v| v.to_str().ok())
	}

	#[tokio::test]
	async fn sends_through_mail_with_the_template_sender() {
		let (url, captured) = mail_server(200, json!({ "id": "log_1" })).await;
		let result = send(
			&source(),
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Session),
			json!({ "to": "test@recipient.com", "variables": { "COMPANY": "Acme Corp" } }),
		)
		.await
		.unwrap();
		assert!(result.success);
		let calls = captured.calls.lock().unwrap();
		let (headers, mail) = &calls[0];
		assert_eq!(header(headers, INTERNAL_ORG_ID_HEADER), Some("org_abc"));
		assert_eq!(
			header(headers, INTERNAL_USER_ID_HEADER),
			Some("usr_operator")
		);
		assert_eq!(header(headers, INTERNAL_SECRET_HEADER), Some("secret"));
		assert_eq!(header(headers, "user-agent"), Some("reloop-template/1.0"));
		// Dashboard sessions carry no key.
		assert_eq!(header(headers, API_KEY_ID_HEADER), None);
		assert_eq!(
			*mail,
			MailBody {
				from: "team@verified.com".into(),
				to: "test@recipient.com".into(),
				subject: "Hello John".into(),
				html: "<p>Welcome John to Acme Corp</p>".into(),
				reply_to: Some("reply@verified.com".into()),
				tags: vec![
					Tag {
						name: "template".into(),
						value: "tpl_123".into()
					},
					Tag {
						name: "test".into(),
						value: "true".into()
					},
				],
			}
		);
	}

	#[tokio::test]
	async fn escapes_values_in_the_body_but_not_the_subject() {
		let (url, captured) = mail_server(200, json!({ "id": "log_1" })).await;
		let mut source = source();
		source.template.as_mut().unwrap().subject = Some("Hi {{{COMPANY}}}".into());
		source.latest_html = Some("<p>{{{COMPANY}}}</p>".into());
		send(
			&source,
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test", "variables": { "COMPANY": "<a href=\"https://evil.example\">Tom & Co</a>" } }),
		)
		.await
		.unwrap();
		let calls = captured.calls.lock().unwrap();
		assert_eq!(
			calls[0].1.html,
			"<p>&lt;a href=&quot;https://evil.example&quot;&gt;Tom &amp; Co&lt;/a&gt;</p>"
		);
		assert_eq!(
			calls[0].1.subject,
			"Hi <a href=\"https://evil.example\">Tom & Co</a>"
		);
	}

	#[tokio::test]
	async fn surfaces_mail_rejections_as_400() {
		let (url, _) = mail_server(
			400,
			json!({ "message": "Failed to send email", "why": "Domain unverified.com is not verified for this organization" }),
		)
		.await;
		let error = send(
			&source(),
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test", "html": "<p>Test</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 400);
		assert_eq!(error.body.message, "Failed to send test email");
		assert_eq!(
			error.body.why.as_deref(),
			Some("Domain unverified.com is not verified for this organization")
		);
		assert_eq!(error.body.fix.as_deref(), Some(errors::TEST_FAILED_FIX));
	}

	#[test]
	fn rejection_falls_back_to_message_then_status() {
		let error = rejection(402, br#"{"message":"No credits","fix":"Top up"}"#);
		assert_eq!(error.body.why.as_deref(), Some("No credits"));
		assert_eq!(error.body.fix.as_deref(), Some("Top up"));
		let error = rejection(502, b"<html>bad gateway</html>");
		assert_eq!(
			error.body.why.as_deref(),
			Some("Mail service returned status 502")
		);
	}

	#[tokio::test]
	async fn an_unreachable_mail_service_does_not_leak_its_address() {
		let error = send(
			&source(),
			&MemoryCounters::default(),
			"http://127.0.0.1:1/api/mail/v1/send",
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test", "html": "<p>x</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 400);
		assert!(!error.body.why.unwrap().contains("127.0.0.1"));
	}

	#[tokio::test]
	async fn needs_a_sender_and_html() {
		let mut no_sender = source();
		no_sender.template.as_mut().unwrap().from_email = None;
		let error = send(
			&no_sender,
			&MemoryCounters::default(),
			"http://unused.invalid",
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test", "html": "<p>Test</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(
			error.body.why.as_deref(),
			Some(
				"Sender email is required to send a test email. Configure it in template details."
			)
		);

		let mut no_html = source();
		no_html.latest_html = None;
		let error = send(
			&no_html,
			&MemoryCounters::default(),
			"http://unused.invalid",
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test", "html": "" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 400);
		assert!(
			error
				.body
				.why
				.unwrap()
				.starts_with("Template HTML content is empty")
		);

		let mut missing = source();
		missing.template = None;
		let error = send(
			&missing,
			&MemoryCounters::default(),
			"http://unused.invalid",
			&ctx(AuthType::Session),
			json!({ "to": "t@r.test" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 404);
	}

	fn restricted_to(domain: &str) -> SenderScope {
		SenderScope::from_entries([ScopeEntry {
			domain: domain.into(),
			email: None,
			domain_deleted: false,
		}])
	}

	#[tokio::test]
	async fn refuses_a_restricted_key_outside_its_scope_before_calling_mail() {
		let (url, captured) = mail_server(200, json!({})).await;
		let mut source = source();
		source.template.as_mut().unwrap().from_email = Some("Team <team@verified.com>".into());
		source.scope = restricted_to("other.com");
		let error = send(
			&source,
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Apikey),
			json!({ "to": "victim@example.com", "html": "<p>phish</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 403);
		assert!(captured.calls.lock().unwrap().is_empty());

		// A sender in the body is checked the same way.
		source.scope = restricted_to("verified.com");
		let error = send(
			&source,
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Apikey),
			json!({ "to": "v@example.com", "fromEmail": "ceo@other.com", "html": "<p>x</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 403);
	}

	#[tokio::test]
	async fn forwards_the_key_id_when_in_scope() {
		let (url, captured) = mail_server(200, json!({ "id": "log_1" })).await;
		let mut source = source();
		source.scope = restricted_to("verified.com");
		send(
			&source,
			&MemoryCounters::default(),
			&url,
			&ctx(AuthType::Apikey),
			json!({ "to": "a@example.com", "html": "<p>x</p>" }),
		)
		.await
		.unwrap();
		let calls = captured.calls.lock().unwrap();
		assert_eq!(header(&calls[0].0, API_KEY_ID_HEADER), Some("key_1"));
	}

	#[tokio::test]
	async fn rate_limits_per_organization_and_fails_closed() {
		let (url, captured) = mail_server(200, json!({ "id": "log_1" })).await;
		let counters = MemoryCounters::default();
		let http = reqwest::Client::new();
		let target = MailTarget {
			http: &http,
			url: &url,
			internal_secret: "s",
		};
		let limits = Limits {
			org_max: 2,
			window_seconds: 3600,
		};
		let source = source();
		let ctx = ctx(AuthType::Session);
		let once = || {
			send_test_email(
				&source,
				&counters,
				&limits,
				&target,
				&ctx,
				"tpl_123",
				body(json!({ "to": "a@example.com", "html": "<p>x</p>" })),
			)
		};
		once().await.unwrap();
		once().await.unwrap();
		assert_eq!(once().await.unwrap_err().status, 429);
		assert_eq!(captured.calls.lock().unwrap().len(), 2);

		let down = MemoryCounters {
			fail: true,
			..Default::default()
		};
		let error: ApiError = send(
			&source,
			&down,
			&url,
			&ctx,
			json!({ "to": "a@example.com", "html": "<p>x</p>" }),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 503);
	}

	#[test]
	fn variables_merge_reserved_defaults_and_input() {
		let template_vars = json!([
			{ "name": "COMPANY", "type": "string", "defaultValue": "Default Co" },
			{ "name": "FIRST_NAME", "type": "string", "defaultValue": "Jane" },
			{ "name": "AGE", "type": "number", "defaultValue": null },
		]);
		let input = json!({ "COMPANY": "", "AGE": 30, "X": null });
		let vars = merged_variables(Some(&template_vars), "to@x.test", input.as_object());
		assert_eq!(vars.get("FIRST_NAME"), Some("Jane"));
		assert_eq!(vars.get("EMAIL"), Some("to@x.test"));
		// Empty input keeps the default; null is skipped.
		assert_eq!(vars.get("COMPANY"), Some("Default Co"));
		assert_eq!(vars.get("AGE"), Some("30"));
		assert_eq!(vars.get("X"), None);
		assert_eq!(vars.get("unsubscribe_url"), Some(TEST_UNSUBSCRIBE_URL));
	}
}
