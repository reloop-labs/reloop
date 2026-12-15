//! `POST /v1/messages/{id}/forward` (routes/messages/forward-message).

use axum::{
	Json,
	extract::{Path, State},
	http::HeaderMap,
};
use chrono::{DateTime, Utc};
use reloop_service::{ApiResult, auth::Auth};
use serde_json::{Map, Value};

use super::{
	db, errors,
	models::{ForwardBody, IncludeAttachments, SendAttachment, SendEmailResponse},
	shared::{header, js_join, non_empty},
};
use crate::{
	extract::JsonBody,
	inbound_attachment_content::forwardable_inbound_attachments,
	mail_send::{SendFromInbox, forward_subject, mailbox_for_sender, proxy_send_to_mail_service},
	mailstore::service::{ForwardSelection, original_message},
	models::iso,
	outbound_attachments::map_email_log_attachments,
	scope,
	state::AppState,
};

/// `attachments.length > 0 || body.attachments ? [...attachments,
/// ...(body.attachments ?? [])] : undefined`.
fn merged_attachments(original: Vec<Value>, extra: Option<&[SendAttachment]>) -> Option<Value> {
	if original.is_empty() && extra.is_none() {
		return None;
	}
	let mut all = original;
	for att in extra.unwrap_or_default() {
		all.push(serde_json::to_value(att).unwrap_or(Value::Null));
	}
	Some(Value::Array(all))
}

/// `escapeHtml`.
fn escape_html(value: &str) -> String {
	value
		.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
		.replace('"', "&quot;")
}

/// `forwardBodies`' input.
pub struct ForwardInput<'a> {
	pub from_name: Option<&'a str>,
	pub from_email: &'a str,
	pub date: Option<DateTime<Utc>>,
	pub subject: &'a str,
	pub to: &'a str,
	pub cc: Option<&'a str>,
	pub text: &'a str,
	pub html: Option<&'a str>,
	pub body_text: Option<&'a str>,
	pub body_html: Option<&'a str>,
}

/// `forwardBodies`: the forwarded text and HTML: the user's note, a
/// "Forwarded message" block, then the original. Header values come from the
/// original sender, so they are escaped before going into HTML.
pub fn forward_bodies(input: &ForwardInput<'_>) -> (String, Option<String>) {
	let from = match input.from_name.filter(|n| !n.is_empty()) {
		Some(name) => format!("{name} <{}>", input.from_email),
		None => input.from_email.to_string(),
	};
	let date = input
		.date
		.map_or_else(|| "Unknown".to_string(), |d| iso(&d));
	let cc = input.cc.filter(|c| !c.is_empty());
	// `[...].filter(Boolean).join("\n")`: the Cc line only when set, and the
	// trailing "" entry is dropped too.
	let mut lines = vec![
		"---------- Forwarded message ----------".to_string(),
		format!("From: {from}"),
		format!("Date: {date}"),
		format!("Subject: {}", input.subject),
		format!("To: {}", input.to),
	];
	if let Some(cc) = cc {
		lines.push(format!("Cc: {cc}"));
	}
	let header = lines.join("\n");

	let cc_html = cc.map_or_else(String::new, |cc| {
		format!("<div><strong>Cc:</strong> {}</div>", escape_html(cc))
	});
	let header_html = format!(
		"<div style=\"font-family: -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif; font-size: 13px; color: #4b5563; line-height: 1.5; padding: 16px 0; border-bottom: 1px solid #e5e7eb; margin-bottom: 16px; background-color: transparent;\">\n\t<div style=\"font-weight: 600; color: #111827; margin-bottom: 8px;\">---------- Forwarded message ----------</div>\n\t<div><strong>From:</strong> {}</div>\n\t<div><strong>Date:</strong> {}</div>\n\t<div><strong>Subject:</strong> {}</div>\n\t<div><strong>To:</strong> {}</div>\n\t{cc_html}\n</div>",
		escape_html(&from),
		escape_html(&date),
		escape_html(input.subject),
		escape_html(input.to),
	);

	let text = match input.body_text.filter(|t| !t.is_empty()) {
		Some(note) => format!("{note}\n\n{header}\n{}", input.text),
		None => format!("{header}\n{}", input.text),
	};
	let html_original = input.html.filter(|h| !h.is_empty());
	let original = html_original.map_or_else(
		|| escape_html(input.text).replace('\n', "<br>"),
		str::to_string,
	);
	let html = match (input.body_html.filter(|h| !h.is_empty()), html_original) {
		(Some(note), _) => Some(format!("{note}<br><br>{header_html}<br>{original}")),
		(None, Some(html)) => Some(format!("{header_html}<br>{html}")),
		(None, None) => None,
	};
	(text, html)
}

/// Forward Message
///
/// Forward an email message to new recipients, appending original headers
#[utoipa::path(
	post,
	path = "/v1/messages/{id}/forward",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesByIdForward",
	params(
		("id" = String, Path, description = "Message ID to forward"),
	),
	request_body = ForwardBody,
	responses(
		(status = 200, description = "Response for status 200", body = SendEmailResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn forward_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
	headers: HeaderMap,
	JsonBody(body): JsonBody<ForwardBody>,
) -> ApiResult<Json<SendEmailResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope =
		scope::resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	scope::assert_message_allowed(&state.db, &scope, organization_id, &id).await?;

	let api_key = header(&headers, "x-api-key").unwrap_or_default();
	let cookie = header(&headers, "cookie");

	// Mail in Dovecot (the route already checked the API key scope).
	if let Some(original) =
		original_message(&state, organization_id, &scope::UNRESTRICTED, &id).await?
	{
		let subject = non_empty(original.subject.clone()).unwrap_or_else(|| "(No Subject)".into());
		let to = original.to.join(", ");
		let cc = (!original.cc.is_empty()).then(|| original.cc.join(", "));
		let (text, html) = forward_bodies(&ForwardInput {
			from_name: original.from_name.as_deref(),
			from_email: &original.from_email,
			date: Some(original.date),
			subject: &subject,
			to: &to,
			cc: cc.as_deref(),
			text: original.text.as_deref().unwrap_or_default(),
			html: original.html.as_deref(),
			body_text: body.text.as_deref(),
			body_html: body.html.as_deref(),
		});
		let selection = match &body.include_attachments {
			None | Some(IncludeAttachments::Flag(true)) => ForwardSelection::All,
			Some(IncludeAttachments::Flag(false)) => ForwardSelection::None,
			Some(IncludeAttachments::Ids(ids)) => ForwardSelection::Ids(ids.clone()),
		};
		let attachments: Vec<Value> = original
			.forward_attachments(&state, &selection)
			.await?
			.iter()
			.map(|a| serde_json::to_value(a).unwrap_or(Value::Null))
			.collect();
		tracing::info!("[INBOX] Forwarding message {id}");
		let result = proxy_send_to_mail_service(
			&state,
			&SendFromInbox {
				mailbox_id: original.mailbox_id.clone(),
				organization_id: organization_id.to_string(),
				user_id: Some(ctx.user_id.clone()),
				api_key_id: ctx.api_key_id.clone(),
				to: Some(body.to.to_value()),
				subject: Some(Value::String(forward_subject(&subject))),
				text: Some(Value::String(text)),
				html: html.map(Value::String),
				cc: body.cc.as_ref().map(|r| r.to_value()),
				bcc: body.bcc.as_ref().map(|r| r.to_value()),
				attachments: merged_attachments(attachments, body.attachments.as_deref()),
				thread_id: None,
				headers: None,
			},
			api_key,
			cookie,
		)
		.await?;
		return Ok(Json(SendEmailResponse::from_mail_service(result)?));
	}

	// Fetch original message (inbound or outbound log)
	let inbound = db::find_inbound(&state.db, &id, organization_id).await?;

	let include_attachments = !matches!(
		body.include_attachments,
		Some(IncludeAttachments::Flag(false))
	);
	let selected_ids: Option<Vec<String>> = match &body.include_attachments {
		Some(IncludeAttachments::Ids(ids)) => {
			// `new Set(selection)`
			let mut unique: Vec<String> = Vec::with_capacity(ids.len());
			for id in ids {
				if !unique.contains(id) {
					unique.push(id.clone());
				}
			}
			Some(unique)
		}
		_ => None,
	};

	let mut original_attachments: Vec<Value> = Vec::new();

	struct Legacy {
		mailbox_id: String,
		from_name: Option<String>,
		from_email: String,
		date: DateTime<Utc>,
		subject: String,
		to: String,
		cc: Option<String>,
		text: String,
		html: Option<String>,
	}

	let legacy = match inbound {
		Some(inbound) => {
			if include_attachments
				&& let Some(raw) = inbound.raw_message.as_deref().filter(|r| !r.is_empty())
			{
				let selected_rows = match &selected_ids {
					Some(ids) => {
						Some(db::selected_inbound_attachments(&state.db, &inbound.id, ids).await?)
					}
					None => None,
				};
				original_attachments =
					forwardable_inbound_attachments(raw, selected_rows.as_deref())
						.iter()
						.map(|a| serde_json::to_value(a).unwrap_or(Value::Null))
						.collect();
			}
			let to = inbound.to_emails.join(", ");
			Legacy {
				mailbox_id: inbound.mailbox_id,
				from_name: inbound.from_name,
				from_email: inbound.from_email,
				date: inbound.date.unwrap_or(inbound.created_at).and_utc(),
				subject: non_empty(inbound.subject).unwrap_or_else(|| "(No Subject)".into()),
				to,
				cc: match inbound.cc_emails {
					Some(Value::Array(items)) => Some(js_join(&items)),
					_ => None,
				},
				text: inbound.text_body.unwrap_or_default(),
				html: non_empty(inbound.html_body),
			}
		}
		None => {
			let Some(outbound) = db::find_email_log(&state.db, &id, organization_id).await? else {
				return Err(errors::message_not_found(&id));
			};
			let mailbox_id =
				mailbox_for_sender(&state.db, organization_id, &outbound.from_email).await?;
			if include_attachments {
				original_attachments = map_email_log_attachments(outbound.attachments.as_ref())
					.into_iter()
					.filter(|att| {
						!att.storage_path.is_empty()
							&& (selected_ids
								.as_ref()
								.is_none_or(|ids| ids.contains(&att.id))
								|| att.content_disposition.as_deref() == Some("inline"))
					})
					.map(|att| {
						let mut item = Map::new();
						item.insert("filename".into(), Value::String(att.filename));
						item.insert("path".into(), Value::String(att.storage_path));
						item.insert("content_type".into(), Value::String(att.content_type));
						if let Some(content_id) = att.content_id.filter(|c| !c.is_empty()) {
							item.insert("content_id".into(), Value::String(content_id));
						}
						Value::Object(item)
					})
					.collect();
			}
			Legacy {
				mailbox_id,
				from_name: outbound.from_name,
				from_email: outbound.from_email,
				date: outbound.sent_at.unwrap_or(outbound.created_at).and_utc(),
				subject: non_empty(Some(outbound.subject)).unwrap_or_else(|| "(No Subject)".into()),
				to: match &outbound.to_emails {
					Value::Array(items) => js_join(items),
					_ => String::new(),
				},
				cc: match outbound.cc_emails {
					Some(Value::Array(items)) => Some(js_join(&items)),
					_ => None,
				},
				text: outbound.text_body.unwrap_or_default(),
				html: non_empty(outbound.html_body),
			}
		}
	};

	// Build forward
	let fwd_subject = forward_subject(&legacy.subject);

	let (forwarded_text, forwarded_html) = forward_bodies(&ForwardInput {
		from_name: legacy.from_name.as_deref(),
		from_email: &legacy.from_email,
		date: Some(legacy.date),
		subject: &legacy.subject,
		to: &legacy.to,
		cc: legacy.cc.as_deref(),
		text: &legacy.text,
		html: legacy.html.as_deref(),
		body_text: body.text.as_deref(),
		body_html: body.html.as_deref(),
	});

	tracing::info!("[INBOX] Forwarding message {id}");

	let result = proxy_send_to_mail_service(
		&state,
		&SendFromInbox {
			mailbox_id: legacy.mailbox_id,
			organization_id: organization_id.to_string(),
			user_id: Some(ctx.user_id.clone()),
			api_key_id: ctx.api_key_id.clone(),
			to: Some(body.to.to_value()),
			subject: Some(Value::String(fwd_subject)),
			text: Some(Value::String(forwarded_text)),
			html: forwarded_html.map(Value::String),
			cc: body.cc.as_ref().map(|r| r.to_value()),
			bcc: body.bcc.as_ref().map(|r| r.to_value()),
			attachments: merged_attachments(original_attachments, body.attachments.as_deref()),
			thread_id: None,
			headers: None,
		},
		api_key,
		cookie,
	)
	.await?;
	Ok(Json(SendEmailResponse::from_mail_service(result)?))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn input<'a>() -> ForwardInput<'a> {
		ForwardInput {
			from_name: Some("Ann <x>"),
			from_email: "ann@x.com",
			date: Some("2026-01-02T03:04:05.006Z".parse().unwrap()),
			subject: "Hi & bye",
			to: "bob@y.com",
			cc: None,
			text: "line1\nline2",
			html: None,
			body_text: None,
			body_html: None,
		}
	}

	#[test]
	fn text_has_the_forwarded_block_and_no_trailing_blank_line() {
		let (text, html) = forward_bodies(&input());
		assert_eq!(
			text,
			"---------- Forwarded message ----------\nFrom: Ann <x> <ann@x.com>\nDate: 2026-01-02T03:04:05.006Z\nSubject: Hi & bye\nTo: bob@y.com\nline1\nline2"
		);
		assert_eq!(html, None);

		let (text, _) = forward_bodies(&ForwardInput {
			body_text: Some("FYI"),
			cc: Some("c@z.com"),
			..input()
		});
		assert!(text.starts_with("FYI\n\n---------- Forwarded message"));
		assert!(text.contains("To: bob@y.com\nCc: c@z.com\nline1"));
	}

	#[test]
	fn html_escapes_headers_and_falls_back_to_the_text() {
		let (_, html) = forward_bodies(&ForwardInput {
			body_html: Some("<p>note</p>"),
			..input()
		});
		let html = html.unwrap();
		assert!(html.starts_with("<p>note</p><br><br><div style=\"font-family"));
		assert!(html.contains("<div><strong>From:</strong> Ann &lt;x&gt; &lt;ann@x.com&gt;</div>"));
		assert!(html.contains("<div><strong>Subject:</strong> Hi &amp; bye</div>"));
		assert!(html.contains("</div>\n\t\n</div><br>line1<br>line2"));

		let (_, html) = forward_bodies(&ForwardInput {
			html: Some("<b>orig</b>"),
			cc: Some("c@z.com"),
			..input()
		});
		let html = html.unwrap();
		assert!(html.contains("\t<div><strong>Cc:</strong> c@z.com</div>\n</div><br><b>orig</b>"));
		assert!(!html.starts_with('\n'));
	}

	#[test]
	fn no_date_is_unknown() {
		let (text, _) = forward_bodies(&ForwardInput {
			date: None,
			from_name: Some(""),
			..input()
		});
		assert!(text.contains("From: ann@x.com\nDate: Unknown\n"));
	}

	#[test]
	fn attachments_merge_only_when_there_are_any() {
		assert_eq!(merged_attachments(Vec::new(), None), None);
		assert_eq!(merged_attachments(Vec::new(), Some(&[])), Some(json!([])));
		let extra = [SendAttachment {
			path: Some("s3/x".into()),
			..SendAttachment::default()
		}];
		assert_eq!(
			merged_attachments(vec![json!({"content": "QQ=="})], Some(&extra)),
			Some(json!([{"content": "QQ=="}, {"path": "s3/x"}]))
		);
	}
}
