//! Step 6 (`sendEmail_step6`, `recordTransmissionFailure`): inject through
//! [`super::kumomta`], with `X-Org-ID`, `X-Domain-ID`, `X-Email-Log-ID`,
//! `X-Api-Key` (API-key sends only), the caller's headers and
//! `X-Reloop-TLS-Mode`; on failure mark the row `failed` and publish
//! `email.failed`, or keep it pending as `outcome_unknown:`.

use std::future::Future;

use chrono::NaiveDateTime;
use reloop_service::bus::events::EMAIL_FAILED;
use serde::Serialize;
use serde_json::Value;

use super::{
	db,
	kumomta::{KumomtaClient, SendDeps, SendEmailOptions},
	mime::{BuildOptions, SentCopyBodies},
};
use crate::{
	errors,
	errors::{SendError, SendResult},
	models::{AttachmentInput, HeaderMap, SendEmailBody},
	state::AppState,
};

/// `sentCopy`: the untracked HTML the sender wrote.
pub struct SentCopy {
	pub html: Option<String>,
}

pub struct Step6Input<'a> {
	pub body: &'a SendEmailBody,
	pub final_subject: &'a str,
	pub final_html: Option<&'a str>,
	pub final_text: Option<&'a str>,
	pub sent_copy: Option<SentCopy>,
	pub organization_id: &'a str,
	pub domain_id: &'a str,
	pub email_log_id: &'a str,
	/// The inject key: the caller's API key, or the internal secret.
	pub api_key: &'a str,
	/// `currentDomain.tls ?? "opportunistic"`.
	pub tls_mode: &'a str,
	pub cookie: Option<&'a str>,
	pub request_api_key: Option<&'a str>,
	pub user_id: Option<&'a str>,
	pub use_internal_inject: bool,
	pub max_attachment_bytes: Option<i64>,
	pub plan_id: Option<&'a str>,
}

/// `{ id, messageId }` from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectResult {
	pub id: String,
	pub message_id: String,
}

/// The `email_log` change `recordTransmissionFailure` makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogFailureUpdate {
	/// `{ errorMessage: "outcome_unknown: …" }`: status and idempotency key
	/// untouched.
	OutcomeUnknown { error_message: String },
	/// `{ status: "failed", errorMessage, failedAt, idempotencyKey: null }`.
	Failed {
		error_message: String,
		failed_at: NaiveDateTime,
	},
}

/// The `email.failed` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailFailedEvent {
	pub organization_id: String,
	pub email_log_id: String,
	pub error_message: String,
	pub timestamp: String,
}

/// `FailureDeps`: the row update and the event, replaceable in tests.
pub trait FailureDeps: Sync {
	fn update_log(
		&self,
		email_log_id: &str,
		set: LogFailureUpdate,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
	fn publish_failed(
		&self,
		event: EmailFailedEvent,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// `defaultFailureDeps`.
struct StateFailureDeps<'a>(&'a AppState);

impl FailureDeps for StateFailureDeps<'_> {
	async fn update_log(&self, email_log_id: &str, set: LogFailureUpdate) -> anyhow::Result<()> {
		match set {
			LogFailureUpdate::OutcomeUnknown { error_message } => {
				db::mark_outcome_unknown(
					&self.0.db,
					email_log_id,
					&error_message,
					reloop_service::billing::now_millis(),
				)
				.await?
			}
			LogFailureUpdate::Failed {
				error_message,
				failed_at,
			} => db::mark_failed(&self.0.db, email_log_id, &error_message, failed_at).await?,
		}
		Ok(())
	}

	async fn publish_failed(&self, event: EmailFailedEvent) -> anyhow::Result<()> {
		self.0.bus.publish(EMAIL_FAILED, &event).await
	}
}

/// Longest stored reason; KumoMTA's error body is echoed into it.
const MAX_ERROR_MESSAGE_CHARS: usize = 500;

/// The reason stored on the log row and sent with `email.failed`. API
/// errors keep their `why` (e.g. "Failed to transmit email. KumoMTA server
/// rejected the request with status 502"), so the dashboard can say what
/// went wrong instead of only that the send failed.
fn error_message(error: &SendError) -> String {
	let message = match error {
		SendError::Api(api) | SendError::OutcomeUnknown(api) => {
			let why = api
				.body
				.why
				.as_deref()
				.map(|why| why.trim().trim_end_matches(':').trim())
				.unwrap_or_default();
			if why.is_empty() {
				api.body.message.clone()
			} else {
				format!("{}. {why}", api.body.message.trim_end_matches('.'))
			}
		}
		SendError::Internal(error) => error.to_string(),
		other => other.to_string(),
	};
	if message.chars().count() > MAX_ERROR_MESSAGE_CHARS {
		let cut: String = message.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
		format!("{cut}…")
	} else {
		message
	}
}

/// `recordTransmissionFailure`: records a KumoMTA inject error on the log
/// row and returns the error to throw.
///
/// Definite rejection (KumoMTA answered non-2xx, refused the connection, or
/// accepted no recipient): the row is marked `failed`, its idempotency key
/// is released so a retry with the same key sends fresh, and email.failed
/// fires.
///
/// Unknown outcome (timeout or dropped connection after the request went
/// out, unreadable 2xx body, or only some recipients accepted): the message
/// may already be queued, so the row stays `pending` with the idempotency
/// key kept (a retry with the key replays instead of sending twice), credits
/// are kept by the caller, nothing is retried automatically, and
/// error_message starts with "outcome_unknown:" so the row can be found and
/// reconciled. KumoMTA's delivery events (keyed by X-Email-Log-ID) move it
/// to delivered/bounced if it was in fact sent.
pub async fn record_transmission_failure<D: FailureDeps>(
	error: SendError,
	organization_id: &str,
	email_log_id: &str,
	deps: &D,
) -> SendError {
	let message = error_message(&error);

	if error.is_transmission_outcome_unknown() {
		tracing::error!(
			organization_id,
			email_log_id,
			error = %message,
			"KumoMTA inject outcome unknown; send kept pending for reconciliation"
		);
		let _ = deps
			.update_log(
				email_log_id,
				LogFailureUpdate::OutcomeUnknown {
					error_message: format!("outcome_unknown: {message}"),
				},
			)
			.await;
		return SendError::OutcomeUnknown(errors::transmission_outcome_unknown(email_log_id));
	}

	// Mark the row failed so it is never stuck in "pending", and release
	// the idempotency key so a retry is a fresh send. The DB error is
	// swallowed so the original send error always propagates.
	let _ = deps
		.update_log(
			email_log_id,
			LogFailureUpdate::Failed {
				error_message: message.clone(),
				failed_at: reloop_service::billing::now_millis(),
			},
		)
		.await;

	// Fire-and-forget webhook fan-out for permanent send failures.
	let _ = deps
		.publish_failed(EmailFailedEvent {
			organization_id: organization_id.to_string(),
			email_log_id: email_log_id.to_string(),
			error_message: message,
			timestamp: crate::js::now_iso(),
		})
		.await;

	error
}

/// The inject headers: routing headers first, the caller's headers over
/// them (object spread: a same-named key keeps its place), the TLS mode
/// last.
fn custom_headers(input: &Step6Input<'_>) -> HeaderMap {
	let mut headers = HeaderMap(vec![
		("X-Org-ID".into(), input.organization_id.into()),
		("X-Domain-ID".into(), input.domain_id.into()),
		("X-Email-Log-ID".into(), input.email_log_id.into()),
	]);
	// Never put the internal secret into outbound message headers.
	if !input.use_internal_inject {
		headers.set("X-Api-Key", input.api_key.to_string());
	}
	for (name, value) in input.body.headers.iter().flat_map(HeaderMap::iter) {
		headers.set(name, value.to_string());
	}
	headers.set("X-Reloop-TLS-Mode", input.tls_mode.to_string());
	headers
}

/// `sendEmail_step6`.
pub async fn send_email_step6(state: &AppState, input: Step6Input<'_>) -> SendResult<InjectResult> {
	let body = input.body;
	let headers = custom_headers(&input);
	// Only string content is passed on.
	let attachments: Option<Vec<AttachmentInput>> = body.attachments.as_ref().map(|list| {
		list.iter()
			.map(|att| AttachmentInput {
				filename: att.filename.clone(),
				content: att.content.clone().filter(Value::is_string),
				path: att.path.clone(),
				content_type: att.content_type.clone(),
				content_id: att.content_id.clone(),
			})
			.collect()
	});
	let options = SendEmailOptions {
		message: BuildOptions {
			from: &body.from,
			to: Some(&body.to),
			subject: input.final_subject,
			text: input.final_text,
			html: input.final_html,
			reply_to: body.reply_to.as_ref(),
			cc: body.cc.as_ref(),
			bcc: body.bcc.as_ref(),
			custom_headers: Some(&headers),
			attachments: attachments.as_deref(),
			sent_copy: input.sent_copy.as_ref().map(|copy| SentCopyBodies {
				html: copy.html.as_deref(),
				text: input.final_text,
			}),
			cookie: input.cookie,
			request_api_key: input.request_api_key,
			user_id: input.user_id,
			organization_id: Some(input.organization_id),
		},
		api_key: Some(input.api_key),
		max_attachment_bytes: input.max_attachment_bytes,
		plan_id: input.plan_id,
	};
	let client = KumomtaClient::new(&state.config.kumomta_http_url, None);
	match client
		.send_email(&SendDeps::from_state(state), &options)
		.await
	{
		Ok(result) => Ok(result),
		Err(error) => Err(record_transmission_failure(
			error,
			input.organization_id,
			input.email_log_id,
			&StateFailureDeps(state),
		)
		.await),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::models::OneOrMany;

	fn body(headers: Option<HeaderMap>) -> SendEmailBody {
		SendEmailBody {
			from: "me@mine.com".into(),
			to: OneOrMany::One("a@b.co".into()),
			subject: "Hi".into(),
			cc: None,
			bcc: None,
			text: None,
			html: None,
			reply_to: None,
			scheduled_at: None,
			headers,
			channel_id: None,
			attachments: None,
			tags: None,
			template: None,
			thread_id: None,
			idempotency_key: None,
		}
	}

	fn input<'a>(body: &'a SendEmailBody, internal: bool) -> Step6Input<'a> {
		Step6Input {
			body,
			final_subject: "Hi",
			final_html: None,
			final_text: Some("Hi"),
			sent_copy: None,
			organization_id: "org_1",
			domain_id: "dom_1",
			email_log_id: "eml_1",
			api_key: "rl_key",
			tls_mode: "opportunistic",
			cookie: None,
			request_api_key: None,
			user_id: None,
			use_internal_inject: internal,
			max_attachment_bytes: None,
			plan_id: None,
		}
	}

	#[test]
	fn inject_headers_in_ts_order() {
		let b = body(Some(HeaderMap(vec![
			("X-Campaign".into(), "spring".into()),
			("X-Reloop-TLS-Mode".into(), "enforced".into()),
		])));
		let names: Vec<(String, String)> = custom_headers(&input(&b, false)).0;
		assert_eq!(
			names,
			vec![
				("X-Org-ID".into(), "org_1".into()),
				("X-Domain-ID".into(), "dom_1".into()),
				("X-Email-Log-ID".into(), "eml_1".into()),
				("X-Api-Key".into(), "rl_key".into()),
				("X-Campaign".into(), "spring".into()),
				("X-Reloop-TLS-Mode".into(), "opportunistic".into()),
			]
		);
		// Internal injects never carry the key.
		let b = body(None);
		assert!(custom_headers(&input(&b, true)).get("X-Api-Key").is_none());
	}

	#[test]
	fn stored_reason_carries_the_why() {
		let kumo = SendError::Api(errors::kumo_mta_error(502, ""));
		assert_eq!(
			error_message(&kumo),
			"Failed to transmit email. KumoMTA server rejected the request with status 502"
		);
		let long = SendError::Api(errors::kumo_mta_error(500, &"x".repeat(2000)));
		assert_eq!(
			error_message(&long).chars().count(),
			MAX_ERROR_MESSAGE_CHARS + 1
		);
		let plain = SendError::Internal(anyhow::anyhow!("connection refused"));
		assert_eq!(error_message(&plain), "connection refused");
	}

	#[test]
	fn failed_event_payload_is_camel_case() {
		let event = EmailFailedEvent {
			organization_id: "o".into(),
			email_log_id: "e".into(),
			error_message: "m".into(),
			timestamp: "t".into(),
		};
		assert_eq!(
			serde_json::to_string(&event).unwrap(),
			r#"{"organizationId":"o","emailLogId":"e","errorMessage":"m","timestamp":"t"}"#
		);
	}
}
