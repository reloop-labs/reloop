//! `KumomtaClient` (`lib/kumomta-client.ts`): `POST <KUMOMTA_HTTP_URL>/api/inject/v1`
//! (Basic `:<apiKey>`, 30 s), bare deduplicated recipients, the outcome
//! classification (definite rejection vs `SendError::KumoOutcomeUnknown`),
//! `recordRfcMessageId`, the Sent-folder copy.

use std::time::Duration;

use reloop_send::template_vars::js_string;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use super::{
	attachments::fetch_error_message,
	db,
	mime::{BuildOptions, UploadConfig, build_rfc_message},
	sent_folder::SentFolder,
	size_gate::{assert_inject_payload_within_limit, get_org_attachment_limit},
	to_bare_email,
	transmit::InjectResult,
};
use crate::{
	errors,
	errors::{SendError, SendResult},
	models::to_list,
	state::AppState,
};

/// What a send needs besides its options.
pub struct SendDeps<'a> {
	pub db: &'a PgPool,
	pub http: &'a reqwest::Client,
	pub upload: UploadConfig<'a>,
	pub sent_folder: &'a SentFolder,
}

impl<'a> SendDeps<'a> {
	pub fn from_state(state: &'a AppState) -> Self {
		Self {
			db: &state.db,
			http: &state.http,
			upload: UploadConfig {
				base_url: &state.config.base_url,
				internal_secret: &state.config.internal_secret,
			},
			sent_folder: &state.sent_folder,
		}
	}
}

/// `SendEmailOptions`: the message, plus how to inject it.
#[derive(Debug, Clone, Default)]
pub struct SendEmailOptions<'a> {
	pub message: BuildOptions<'a>,
	pub api_key: Option<&'a str>,
	/// Per-plan cap. Resolved from `organization_plan` when omitted.
	pub max_attachment_bytes: Option<i64>,
	pub plan_id: Option<&'a str>,
}

/// KumoMTA `/api/inject/v1` request.
#[derive(Serialize)]
struct InjectRequest<'a> {
	envelope_sender: String,
	recipients: Vec<InjectRecipient>,
	content: &'a str,
}

#[derive(Serialize)]
struct InjectRecipient {
	email: String,
}

/// Fetch errors raised before KumoMTA could have read the request (refused
/// connection, DNS failure): nothing was queued, so the send can be marked
/// failed and retried. Anything else (timeout, reset mid-request) may have
/// been accepted.
fn is_definitely_not_sent(error: &reqwest::Error) -> bool {
	error.is_connect() && !error.is_timeout()
}

/// JS `(value ?? 0) > 0` for a JSON field.
fn js_positive(value: Option<&Value>) -> bool {
	match value {
		None | Some(Value::Null) => false,
		Some(Value::Bool(b)) => *b,
		Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n > 0.0),
		Some(Value::String(s)) => {
			let s = crate::js::js_trim(s);
			s.is_empty()
				.then_some(0.0)
				.or_else(|| s.parse::<f64>().ok())
				.is_some_and(|n| n > 0.0)
		}
		Some(Value::Array(items)) => match items.as_slice() {
			[] => false,
			[one] => js_positive(Some(one)),
			_ => false,
		},
		Some(Value::Object(_)) => false,
	}
}

/// `value?.length ?? 0` for a JSON field.
fn js_length(value: Option<&Value>) -> usize {
	match value {
		Some(Value::Array(items)) => items.len(),
		Some(Value::String(s)) => s.encode_utf16().count(),
		_ => 0,
	}
}

/// `Array.prototype.join` item: `null` is empty.
fn join_item(value: &Value) -> String {
	match value {
		Value::Null => String::new(),
		other => js_string(other),
	}
}

/// The items of `[...value]` (`?? []`): `None` when JS would throw (not
/// iterable).
fn spread(value: Option<&Value>) -> Option<Vec<Value>> {
	match value {
		None | Some(Value::Null) => Some(Vec::new()),
		Some(Value::Array(items)) => Some(items.clone()),
		Some(Value::String(s)) => Some(s.chars().map(|c| Value::String(c.to_string())).collect()),
		Some(_) => None,
	}
}

pub struct KumomtaClient {
	base_url: String,
	timeout: Duration,
}

impl KumomtaClient {
	/// `new KumomtaClient({ baseUrl, timeoutMs })` (default 30 s).
	pub fn new(base_url: &str, timeout: Option<Duration>) -> Self {
		Self {
			base_url: base_url.trim_end_matches('/').to_string(),
			timeout: timeout.unwrap_or(Duration::from_secs(30)),
		}
	}

	/// `sendEmail(options)`.
	pub async fn send_email(
		&self,
		deps: &SendDeps<'_>,
		options: &SendEmailOptions<'_>,
	) -> SendResult<InjectResult> {
		let message = &options.message;
		let to_list = to_list(message.to);
		// Resolve the plan limit first so oversized sends fail before MIME
		// composition or KumoMTA traffic.
		let mut max_attachment_bytes = options.max_attachment_bytes;
		let mut plan_id = options.plan_id.map(str::to_string);
		if max_attachment_bytes.is_none()
			&& let Some(organization_id) = message.organization_id.filter(|o| !o.is_empty())
		{
			let limit = get_org_attachment_limit(deps.db, organization_id).await?;
			max_attachment_bytes = Some(limit.max_attachment_bytes);
			plan_id = Some(limit.plan_id);
		}
		let built = build_rfc_message(
			message,
			deps.upload,
			max_attachment_bytes,
			plan_id.as_deref(),
		)
		.await?;

		// Deduplicate recipients across To, CC and BCC to avoid multiple
		// deliveries to the same address. Envelope RCPT must be bare emails:
		// "Name <email>" forms are only valid in message headers.
		let mut recipients: Vec<String> = Vec::new();
		let lists = [
			to_list,
			crate::models::to_list(message.cc.filter(|v| !is_empty_string(v))),
			crate::models::to_list(message.bcc.filter(|v| !is_empty_string(v))),
		];
		for email in lists.iter().flatten() {
			let bare = to_bare_email(email);
			if !bare.is_empty() && !recipients.contains(&bare) {
				recipients.push(bare);
			}
		}

		let payload = InjectRequest {
			envelope_sender: to_bare_email(message.from),
			recipients: recipients
				.into_iter()
				.map(|email| InjectRecipient { email })
				.collect(),
			content: &built.content,
		};

		// Final guard on the base64-inflated wire payload so callers get a
		// plan-aware 413 instead of KumoMTA's generic 413 as a 500.
		let wire_body = serde_json::to_string(&payload).map_err(anyhow::Error::from)?;
		assert_inject_payload_within_limit(wire_body.len() as i64)?;

		let mut request = deps
			.http
			.post(format!("{}/api/inject/v1", self.base_url))
			.timeout(self.timeout)
			.header("Content-Type", "application/json");
		if let Some(api_key) = options.api_key.filter(|k| !k.is_empty()) {
			use base64::Engine;
			let token = base64::engine::general_purpose::STANDARD.encode(format!(":{api_key}"));
			request = request.header("Authorization", format!("Basic {token}"));
		}

		let response = match request.body(wire_body).send().await {
			Ok(response) => response,
			Err(error) => {
				let definite = is_definitely_not_sent(&error);
				let message_text = fetch_error_message(error);
				tracing::error!(error = %message_text, "Failed to reach KumoMTA HTTP API");
				tracing::debug!(from = message.from, to = ?to_list_debug(message), "KumoMTA HTTP API unreachable for");
				if definite {
					return Err(SendError::Internal(anyhow::anyhow!(message_text)));
				}
				// Timed out or dropped after the request went out: KumoMTA may
				// have queued it, so it must not be treated as a failed send.
				return Err(SendError::KumoOutcomeUnknown(message_text));
			}
		};

		let status = response.status().as_u16();
		if status == 422 {
			let body = response
				.text()
				.await
				.unwrap_or_else(|_| "422 Unprocessable Entity".into());
			tracing::error!(body = %body, "KumoMTA rejected message: content syntax error (422)");
			tracing::debug!(from = message.from, to = ?to_list_debug(message), "KumoMTA 422 for");
			return Err(
				errors::kumo_mta_error(422, &format!("Invalid message content: {body}")).into(),
			);
		}
		if !response.status().is_success() {
			let body = response
				.text()
				.await
				.unwrap_or_else(|_| format!("HTTP {status}"));
			tracing::error!(status, body = %body, "KumoMTA HTTP API returned non-2xx");
			tracing::debug!(from = message.from, to = ?to_list_debug(message), "KumoMTA non-2xx for");
			return Err(errors::kumo_mta_error(status, &body).into());
		}

		// 2xx means KumoMTA accepted the request; only the body may be lost.
		let result: Value = match response.text().await {
			Err(error) => {
				return Err(SendError::KumoOutcomeUnknown(format!(
					"unreadable inject response: {}",
					fetch_error_message(error)
				)));
			}
			Ok(text) => match serde_json::from_str(&text) {
				Ok(value) => value,
				Err(_) => {
					return Err(SendError::KumoOutcomeUnknown(
						"unreadable inject response: Failed to parse JSON".into(),
					));
				}
			},
		};
		if result.is_null() {
			// `result.fail_count` on `null` threw a TypeError in TS.
			return Err(SendError::Internal(anyhow::anyhow!(
				"null is not an object (evaluating 'result.fail_count')"
			)));
		}

		// Surface partial failures: KumoMTA returns 200 even when some
		// recipients were rejected.
		if js_positive(result.get("fail_count")) || js_length(result.get("errors")) > 0 {
			let failed = match result.get("failed_recipients") {
				None | Some(Value::Null) => Vec::new(),
				Some(Value::Array(items)) => items
					.iter()
					.map(|email| format!("failed: {}", js_string(email)))
					.collect(),
				Some(_) => {
					return Err(SendError::Internal(anyhow::anyhow!(
						"result.failed_recipients.map is not a function"
					)));
				}
			};
			let Some(errors_list) = spread(result.get("errors")) else {
				return Err(SendError::Internal(anyhow::anyhow!(
					"result.errors is not iterable"
				)));
			};
			let joined = failed
				.into_iter()
				.chain(errors_list.iter().map(join_item))
				.collect::<Vec<_>>()
				.join("; ");
			let reason = if joined.is_empty() {
				"unknown injection failure".to_string()
			} else {
				joined
			};
			tracing::error!(
				fail_count = ?result.get("fail_count"),
				errors = ?result.get("errors"),
				"KumoMTA injection had failures"
			);
			tracing::debug!(
				failed_recipients = ?result.get("failed_recipients"),
				from = message.from,
				to = ?to_list_debug(message),
				"KumoMTA injection failures for"
			);
			// Some recipients were queued: the message is out, so a "failed"
			// row (which frees the idempotency key) would invite a duplicate
			// send to the recipients that did get it.
			if js_positive(result.get("success_count")) {
				return Err(SendError::KumoOutcomeUnknown(format!(
					"partial acceptance: {reason}"
				)));
			}
			return Err(errors::kumo_mta_error(200, &reason).into());
		}

		// KumoMTA inject/v1 does not return a per-message ID; the
		// X-Email-Log-ID header value ties the inject call to the log row.
		let message_id = message
			.custom_headers
			.and_then(|h| h.get("X-Email-Log-ID"))
			.unwrap_or("")
			.to_string();

		tracing::info!(
			message_id = %message_id,
			success_count = ?result.get("success_count"),
			"Email injected via KumoMTA HTTP API"
		);
		tracing::debug!(from = message.from, to = ?to_list_debug(message), subject = message.subject, "Injected");

		if !message_id.is_empty() {
			record_rfc_message_id(deps.db, &message_id, &built.rfc_message_id).await;
		}
		if let Some(sent_copy) = &built.sent_copy {
			deps.sent_folder
				.file(
					deps.db,
					message.organization_id,
					&to_bare_email(message.from),
					sent_copy,
					&message_id,
				)
				.await;
		}

		Ok(InjectResult {
			id: message_id.clone(),
			message_id,
		})
	}
}

/// `if (options.cc)`: an empty string is falsy.
fn is_empty_string(value: &&crate::models::OneOrMany) -> bool {
	matches!(value, crate::models::OneOrMany::One(v) if v.is_empty())
}

fn to_list_debug(message: &BuildOptions<'_>) -> Vec<String> {
	to_list(message.to)
}

/// `recordRfcMessageId`: lets delivery status be matched to the message in
/// the mailbox later. Best effort.
async fn record_rfc_message_id(db: &PgPool, email_log_id: &str, rfc_message_id: &str) {
	if let Err(error) = db::set_rfc_message_id(
		db,
		email_log_id,
		rfc_message_id,
		reloop_service::billing::now_millis(),
	)
	.await
	{
		tracing::warn!(email_log_id, error = %error, "Failed to record RFC Message-ID");
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use axum::{Router, http::StatusCode, response::IntoResponse, routing::post};
	use serde_json::json;

	use super::*;
	use crate::{
		compose::transmit::{
			EmailFailedEvent, FailureDeps, LogFailureUpdate, record_transmission_failure,
		},
		config::test_config,
		models::OneOrMany,
	};

	type Handler = Arc<Mutex<Box<dyn Fn() -> axum::response::Response + Send>>>;

	struct Kumo {
		client: KumomtaClient,
		handler: Handler,
		db: PgPool,
		sent_folder: SentFolder,
		http: reqwest::Client,
	}

	impl Kumo {
		async fn start() -> Self {
			let handler: Handler = Arc::new(Mutex::new(Box::new(|| "{}".into_response())));
			let shared = handler.clone();
			let router = Router::new().route(
				"/api/inject/v1",
				post(move || {
					let shared = shared.clone();
					async move {
						let slow = {
							let h = shared.lock().unwrap();
							h()
						};
						if slow.status() == StatusCode::REQUEST_TIMEOUT {
							tokio::time::sleep(Duration::from_millis(1_000)).await;
						}
						slow
					}
				}),
			);
			let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
			let addr = listener.local_addr().unwrap();
			tokio::spawn(async move {
				axum::serve(listener, router).await.ok();
			});
			let http = reloop_service::http::client().unwrap();
			Self {
				client: KumomtaClient::new(
					&format!("http://{addr}"),
					Some(Duration::from_millis(200)),
				),
				handler,
				db: PgPool::connect_lazy("postgresql://reloop:reloop123@localhost:5432/reloop")
					.unwrap(),
				sent_folder: SentFolder::new(&test_config(), http.clone()),
				http,
			}
		}

		fn respond(&self, f: impl Fn() -> axum::response::Response + Send + 'static) {
			*self.handler.lock().unwrap() = Box::new(f);
		}

		async fn send_error(&self, client: &KumomtaClient) -> Option<SendError> {
			let to = OneOrMany::Many(vec!["a@customer.org".into(), "b@customer.org".into()]);
			let deps = SendDeps {
				db: &self.db,
				http: &self.http,
				upload: UploadConfig {
					base_url: "https://local.reloop.sh",
					internal_secret: "s",
				},
				sent_folder: &self.sent_folder,
			};
			client
				.send_email(
					&deps,
					&SendEmailOptions {
						message: BuildOptions {
							from: "me@mine.com",
							to: Some(&to),
							subject: "Hi",
							text: Some("Hi"),
							..Default::default()
						},
						max_attachment_bytes: Some(1024),
						plan_id: Some("free"),
						..Default::default()
					},
				)
				.await
				.err()
		}
	}

	// ── test/kumo-ambiguous-outcome.test.ts: KumoMTA inject outcome ──

	#[tokio::test]
	async fn timeout_after_the_request_went_out_is_unknown_not_failed() {
		let kumo = Kumo::start().await;
		kumo.respond(|| {
			(
				StatusCode::REQUEST_TIMEOUT,
				axum::Json(json!({"success_count": 2, "fail_count": 0})),
			)
				.into_response()
		});
		let error = kumo.send_error(&kumo.client).await.unwrap();
		assert!(
			matches!(&error, SendError::KumoOutcomeUnknown(reason) if reason == "The operation timed out."),
			"{error:?}"
		);
	}

	#[tokio::test]
	async fn partial_acceptance_is_unknown_some_recipients_already_have_it() {
		let kumo = Kumo::start().await;
		kumo.respond(|| {
			axum::Json(json!({
				"success_count": 1,
				"fail_count": 1,
				"failed_recipients": ["b@customer.org"],
				"errors": [],
			}))
			.into_response()
		});
		let error = kumo.send_error(&kumo.client).await.unwrap();
		assert!(error.is_transmission_outcome_unknown());
		assert_eq!(
			error.to_string(),
			"KumoMTA outcome unknown: partial acceptance: failed: b@customer.org"
		);
	}

	#[tokio::test]
	async fn unreadable_2xx_body_is_unknown() {
		let kumo = Kumo::start().await;
		kumo.respond(|| "not json".into_response());
		assert!(
			kumo.send_error(&kumo.client)
				.await
				.unwrap()
				.is_transmission_outcome_unknown()
		);
	}

	#[tokio::test]
	async fn nothing_accepted_is_a_definite_failure() {
		let kumo = Kumo::start().await;
		kumo.respond(|| {
			axum::Json(json!({
				"success_count": 0,
				"fail_count": 2,
				"failed_recipients": ["a@customer.org", "b@customer.org"],
				"errors": [],
			}))
			.into_response()
		});
		let error = kumo.send_error(&kumo.client).await.unwrap();
		assert_eq!(error.structured().unwrap().status.as_u16(), 500);
		assert!(!error.is_transmission_outcome_unknown());
	}

	#[tokio::test]
	async fn non_2xx_and_refused_connections_are_definite_failures() {
		let kumo = Kumo::start().await;
		kumo.respond(|| (StatusCode::SERVICE_UNAVAILABLE, "bad").into_response());
		let error = kumo.send_error(&kumo.client).await.unwrap();
		assert!(!error.is_transmission_outcome_unknown());
		assert_eq!(
			error.structured().unwrap().body.why.as_deref(),
			Some("KumoMTA server rejected the request with status 503: bad")
		);

		let closed = KumomtaClient::new("http://127.0.0.1:1", None);
		let refused = kumo.send_error(&closed).await.unwrap();
		assert!(matches!(refused, SendError::Internal(_)));
		assert!(!refused.is_transmission_outcome_unknown());
	}

	#[tokio::test]
	async fn a_422_is_an_invalid_content_failure() {
		let kumo = Kumo::start().await;
		kumo.respond(|| (StatusCode::UNPROCESSABLE_ENTITY, "bad header").into_response());
		let error = kumo.send_error(&kumo.client).await.unwrap();
		assert_eq!(
			error.structured().unwrap().body.why.as_deref(),
			Some(
				"KumoMTA server rejected the request with status 422: Invalid message content: bad header"
			)
		);
	}

	#[tokio::test]
	async fn success_without_a_log_id_header_returns_empty_ids() {
		let kumo = Kumo::start().await;
		kumo.respond(|| axum::Json(json!({"success_count": 2, "fail_count": 0})).into_response());
		let to = OneOrMany::One("a@customer.org".into());
		let deps = SendDeps {
			db: &kumo.db,
			http: &kumo.http,
			upload: UploadConfig {
				base_url: "https://local.reloop.sh",
				internal_secret: "s",
			},
			sent_folder: &kumo.sent_folder,
		};
		let result = kumo
			.client
			.send_email(
				&deps,
				&SendEmailOptions {
					message: BuildOptions {
						from: "me@mine.com",
						to: Some(&to),
						subject: "Hi",
						text: Some("Hi"),
						..Default::default()
					},
					max_attachment_bytes: Some(1024),
					..Default::default()
				},
			)
			.await
			.unwrap();
		assert_eq!(
			result,
			InjectResult {
				id: String::new(),
				message_id: String::new()
			}
		);
	}

	// ── test/kumo-ambiguous-outcome.test.ts: recordTransmissionFailure ──

	#[derive(Default)]
	struct FakeDeps {
		updates: Mutex<Vec<LogFailureUpdate>>,
		published: Mutex<Vec<EmailFailedEvent>>,
	}

	impl FailureDeps for FakeDeps {
		async fn update_log(&self, _id: &str, set: LogFailureUpdate) -> anyhow::Result<()> {
			self.updates.lock().unwrap().push(set);
			Ok(())
		}

		async fn publish_failed(&self, event: EmailFailedEvent) -> anyhow::Result<()> {
			self.published.lock().unwrap().push(event);
			Ok(())
		}
	}

	#[tokio::test]
	async fn unknown_outcome_keeps_the_row_pending_with_its_idempotency_key() {
		let deps = FakeDeps::default();
		let thrown = record_transmission_failure(
			SendError::KumoOutcomeUnknown("The operation timed out.".into()),
			"org_1",
			"eml_1",
			&deps,
		)
		.await;
		// No status change (stays pending), key not released, no email.failed.
		assert_eq!(
			*deps.updates.lock().unwrap(),
			vec![LogFailureUpdate::OutcomeUnknown {
				error_message: "outcome_unknown: KumoMTA outcome unknown: The operation timed out."
					.into()
			}]
		);
		assert!(deps.published.lock().unwrap().is_empty());
		// The client-facing error keeps the marker so the controller keeps
		// credits and does not treat it as "nothing was sent".
		let api = thrown.structured().unwrap();
		assert_eq!(api.status.as_u16(), 502);
		assert_eq!(api.body.message, "Email send status unknown");
		assert!(thrown.is_transmission_outcome_unknown());
	}

	#[tokio::test]
	async fn definite_rejection_marks_failed_releases_the_key_and_notifies() {
		let deps = FakeDeps::default();
		let original = errors::kumo_mta_error(503, "unavailable");
		let thrown =
			record_transmission_failure(original.clone().into(), "org_1", "eml_1", &deps).await;
		let api = thrown.structured().unwrap();
		assert_eq!(api.status, original.status);
		assert_eq!(api.body.why, original.body.why);
		let updates = deps.updates.lock().unwrap();
		assert!(matches!(
			&updates[0],
			LogFailureUpdate::Failed { error_message, .. } if error_message == "Failed to transmit email. KumoMTA server rejected the request with status 503: unavailable"
		));
		let published = deps.published.lock().unwrap();
		assert_eq!(published.len(), 1);
		assert_eq!(published[0].organization_id, "org_1");
		assert_eq!(published[0].email_log_id, "eml_1");
	}
}
