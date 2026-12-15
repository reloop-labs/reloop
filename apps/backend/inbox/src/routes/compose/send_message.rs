//! `POST /v1/messages/send` (routes/messages/send-message).
//!
//! Sends right away through the mail service, or, with `scheduledAt` or an
//! undo window, queues a `pending_outbound_email` row that the
//! `pending-outbound` cron flushes.

use axum::{Json, extract::State, http::HeaderMap};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use serde_json::{Map, Value};

use super::{
	db, errors,
	models::{
		PendingSendResponse, SendEmailResponse, SendMessageBody, SendOrPendingResponse,
		attachments_value,
	},
	shared::header,
};
use crate::{
	extract::JsonBody,
	mail_send::{SendFromInbox, proxy_send_to_mail_service},
	models::iso,
	scope,
	state::AppState,
};

/// The largest time value a JS `Date` holds (±8.64e15 ms).
const MAX_JS_DATE_MS: f64 = 8.64e15;

/// What `new Date(value)` reads, for the formats clients send: RFC 3339 /
/// ISO 8601 with any offset, a zone-less date-time (UTC, as the servers run
/// in UTC), a bare date (UTC midnight) or an RFC 2822 date. `None` is JS's
/// `Invalid Date`. Milliseconds, like a JS `Date`.
pub fn parse_js_date(value: &str) -> Option<DateTime<Utc>> {
	let value = value.trim();
	let parsed = DateTime::parse_from_rfc3339(value)
		.ok()
		// `+0530` offsets, which JS accepts and RFC 3339 does not.
		.or_else(|| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z").ok())
		.or_else(|| DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M%:z").ok())
		.map(|at| at.with_timezone(&Utc))
		.or_else(|| {
			[
				"%Y-%m-%dT%H:%M:%S%.f",
				"%Y-%m-%dT%H:%M",
				"%Y-%m-%d %H:%M:%S%.f",
				"%Y-%m-%d %H:%M",
			]
			.into_iter()
			.find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
			.map(|at| at.and_utc())
		})
		.or_else(|| {
			NaiveDate::parse_from_str(value, "%Y-%m-%d")
				.ok()
				.and_then(|d| d.and_hms_opt(0, 0, 0))
				.map(|at| at.and_utc())
		})
		.or_else(|| {
			DateTime::parse_from_rfc2822(value)
				.ok()
				.map(|at| at.with_timezone(&Utc))
		})?;
	DateTime::from_timestamp_millis(parsed.timestamp_millis())
}

/// `new Date(Date.now() + seconds * 1000)`; `None` when out of a JS
/// `Date`'s range (Invalid Date).
pub fn undo_send_at(now: DateTime<Utc>, seconds: f64) -> Option<DateTime<Utc>> {
	let ms = now.timestamp_millis() as f64 + seconds * 1000.0;
	if !ms.is_finite() || ms.abs() > MAX_JS_DATE_MS {
		return None;
	}
	DateTime::from_timestamp_millis(ms.trunc() as i64)
}

/// Send Email
///
/// Send a new email message on behalf of a mailbox
#[utoipa::path(
	post,
	path = "/v1/messages/send",
	tag = "Messages",
	operation_id = "postApiInboxV1MessagesSend",
	request_body = SendMessageBody,
	responses(
		(status = 200, description = "Response for status 200", body = SendOrPendingResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn send_message(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	headers: HeaderMap,
	JsonBody(body): JsonBody<SendMessageBody>,
) -> ApiResult<Json<SendOrPendingResponse>> {
	body.validate()?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let scope =
		scope::resolve_mailbox_scope(&state.db, organization_id, ctx.api_key_id.as_deref()).await?;
	scope::assert_mailbox_allowed(&scope, Some(&body.mailbox_id))?;

	tracing::info!(
		mailbox_id = %body.mailbox_id,
		"[INBOX] Sending new message from mailbox {}",
		body.mailbox_id
	);

	// Default 0: send immediately unless the client opts into an undo window.
	let undo_window_seconds = body.undo_window_seconds.unwrap_or(0.0);
	let scheduled_at = body.scheduled_at.as_deref().filter(|s| !s.is_empty());
	let should_defer = scheduled_at.is_some() || undo_window_seconds > 0.0;

	if should_defer {
		if !crate::mailstore::access::mailbox_exists(&state.db, &body.mailbox_id, organization_id)
			.await?
		{
			return Err(crate::errors::mailbox_not_found(&body.mailbox_id));
		}

		let send_at = match scheduled_at {
			Some(value) => parse_js_date(value),
			None => undo_send_at(Utc::now(), undo_window_seconds),
		}
		.ok_or_else(errors::invalid_scheduled_at)?;

		// `payload`, as JSON.stringify wrote it (undefined fields dropped).
		let mut payload = Map::new();
		payload.insert("to".into(), body.to.to_value());
		payload.insert("subject".into(), Value::String(body.subject.clone()));
		if let Some(text) = &body.text {
			payload.insert("text".into(), Value::String(text.clone()));
		}
		if let Some(html) = &body.html {
			payload.insert("html".into(), Value::String(html.clone()));
		}
		if let Some(cc) = &body.cc {
			payload.insert("cc".into(), cc.to_value());
		}
		if let Some(bcc) = &body.bcc {
			payload.insert("bcc".into(), bcc.to_value());
		}
		if let Some(attachments) = &body.attachments {
			payload.insert("attachments".into(), attachments_value(attachments));
		}
		payload.insert("userId".into(), Value::String(ctx.user_id.clone()));
		if let Some(api_key_id) = &ctx.api_key_id {
			payload.insert("apiKeyId".into(), Value::String(api_key_id.clone()));
		}

		let Some(id) = db::insert_pending(
			&state.db,
			organization_id,
			&body.mailbox_id,
			send_at.naive_utc(),
			&Value::Object(payload),
		)
		.await?
		else {
			return Err(errors::queue_failed());
		};

		let send_at = iso(&send_at);
		tracing::info!("[INBOX] Queued pending outbound {id} for {send_at}");

		return Ok(Json(SendOrPendingResponse::Pending(PendingSendResponse {
			success: true,
			pending: true,
			id: id.clone(),
			send_at,
			message_id: id,
		})));
	}

	let result = proxy_send_to_mail_service(
		&state,
		&SendFromInbox {
			mailbox_id: body.mailbox_id.clone(),
			organization_id: organization_id.to_string(),
			to: Some(body.to.to_value()),
			subject: Some(Value::String(body.subject.clone())),
			text: body.text.clone().map(Value::String),
			html: body.html.clone().map(Value::String),
			cc: body.cc.as_ref().map(|r| r.to_value()),
			bcc: body.bcc.as_ref().map(|r| r.to_value()),
			user_id: Some(ctx.user_id.clone()),
			api_key_id: ctx.api_key_id.clone(),
			attachments: body.attachments.as_deref().map(attachments_value),
			..SendFromInbox::default()
		},
		header(&headers, "x-api-key").unwrap_or_default(),
		header(&headers, "cookie"),
	)
	.await?;

	// The mail service files the sender's copy in the mailbox's Sent folder
	// (Dovecot), which is where the conversation lives now.
	Ok(Json(SendOrPendingResponse::Sent(
		SendEmailResponse::from_mail_service(result).map_err(|_| union_mismatch())?,
	)))
}

/// The route's 200 schema is `sendEmailOrPendingResponse`, a union: Elysia
/// reports a body that fits neither member at the root, naming the members.
fn union_mismatch() -> ApiError {
	ApiError::validation(
		"response",
		vec![crate::extract::field_error(
			"/",
			"Value should be one of 'object', 'object'",
		)],
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_mail_service_answer_outside_the_union_fails_at_the_root() {
		let error = union_mismatch();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/");
		assert_eq!(
			error.body.why.as_deref(),
			Some("The response did not match the schema for this endpoint.")
		);
	}

	#[test]
	fn parse_js_date_reads_what_clients_send() {
		let ms = |v: &str| parse_js_date(v).map(|d| iso(&d));
		assert_eq!(
			ms("2026-12-16T10:00:00Z").as_deref(),
			Some("2026-12-16T10:00:00.000Z")
		);
		assert_eq!(
			ms("2026-12-16T10:00:00.123456+02:00").as_deref(),
			Some("2026-12-16T08:00:00.123Z")
		);
		assert_eq!(
			ms("2026-12-16T10:00").as_deref(),
			Some("2026-12-16T10:00:00.000Z")
		);
		assert_eq!(
			ms("2026-12-16").as_deref(),
			Some("2026-12-16T00:00:00.000Z")
		);
		assert_eq!(
			ms("Wed, 16 Dec 2026 10:00:00 +0000").as_deref(),
			Some("2026-12-16T10:00:00.000Z")
		);
		assert_eq!(ms("tomorrow"), None);
		assert_eq!(ms("2026-13-01"), None);
	}

	#[test]
	fn undo_window_adds_seconds_like_date_now() {
		let now: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
		assert_eq!(
			iso(&undo_send_at(now, 1.5).unwrap()),
			"2026-01-01T00:00:01.500Z"
		);
		assert_eq!(undo_send_at(now, 1e300), None);
	}
}
