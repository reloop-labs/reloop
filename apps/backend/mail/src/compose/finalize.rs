//! Step 7 (`finalizeEmail_step7`): mark the row `sent`, publish
//! `email.scheduled` (scheduled more than 5 s ahead) or `email.sent`
//! (`creditsReserved: true`, `prepaidCharged`), and build the response.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use reloop_service::bus::events::{EMAIL_SCHEDULED, EMAIL_SENT};
use serde::Serialize;

use super::{db, transmit::InjectResult};
use crate::js::{now_iso, to_iso_string};
use crate::{
	errors::SendResult,
	models::{SendEmailBody, SendEmailResponse},
	state::AppState,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailScheduledEvent<'a> {
	organization_id: &'a str,
	email_log_id: &'a str,
	recipient_count: i64,
	scheduled_at: &'a str,
	timestamp: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailSentEvent<'a> {
	organization_id: &'a str,
	email_log_id: &'a str,
	recipient_count: i64,
	credits_reserved: bool,
	prepaid_charged: i64,
	timestamp: &'a str,
}

/// `Date.parse` for the ISO 8601 forms the API documents: with an offset or
/// `Z`, or a local date-time (taken as UTC, the server's zone), or a date
/// (UTC midnight). `None` where JS gives `NaN`.
fn js_date_parse(value: &str) -> Option<DateTime<Utc>> {
	let value = value.trim();
	if let Ok(at) = DateTime::parse_from_rfc3339(value) {
		return Some(at.with_timezone(&Utc));
	}
	for format in [
		"%Y-%m-%dT%H:%M:%S%.f%:z",
		"%Y-%m-%dT%H:%M%:z",
		"%Y-%m-%dT%H:%MZ",
	] {
		if let Ok(at) = DateTime::parse_from_str(&value.replace('Z', "+00:00"), format) {
			return Some(at.with_timezone(&Utc));
		}
	}
	for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
		if let Ok(at) = NaiveDateTime::parse_from_str(value, format) {
			return Some(at.and_utc());
		}
	}
	NaiveDate::parse_from_str(value, "%Y-%m-%d")
		.ok()
		.and_then(|d| d.and_hms_opt(0, 0, 0))
		.map(|at| at.and_utc())
}

/// `isFutureScheduled`: the ISO time when `scheduled_at` is more than ~5 s
/// in the future (avoids flapping near "now").
fn is_future_scheduled(scheduled_at: Option<&str>, now: DateTime<Utc>) -> Option<String> {
	let scheduled_at = scheduled_at.filter(|s| !s.is_empty())?;
	let at = js_date_parse(scheduled_at)?;
	if at.timestamp_millis() <= now.timestamp_millis() + 5_000 {
		return None;
	}
	Some(to_iso_string(at))
}

/// `finalizeEmail_step7`.
pub async fn finalize_email_step7(
	state: &AppState,
	email_log_id: &str,
	result: &InjectResult,
	organization_id: &str,
	body: &SendEmailBody,
	prepaid_charged: i64,
) -> SendResult<SendEmailResponse> {
	let message_id = if result.message_id.is_empty() {
		email_log_id
	} else {
		&result.message_id
	};
	db::mark_sent(
		&state.db,
		email_log_id,
		message_id,
		&result.id,
		reloop_service::billing::now_millis(),
	)
	.await?;

	let total_recipients = body.recipient_count();
	let timestamp = now_iso();
	let scheduled_at = is_future_scheduled(body.scheduled_at.as_deref(), Utc::now());

	match &scheduled_at {
		Some(scheduled_at) => {
			state
				.bus
				.publish(
					EMAIL_SCHEDULED,
					&EmailScheduledEvent {
						organization_id,
						email_log_id,
						recipient_count: total_recipients,
						scheduled_at,
						timestamp: &timestamp,
					},
				)
				.await?
		}
		None => {
			state
				.bus
				.publish(
					EMAIL_SENT,
					&EmailSentEvent {
						organization_id,
						email_log_id,
						recipient_count: total_recipients,
						credits_reserved: true,
						prepaid_charged,
						timestamp: &timestamp,
					},
				)
				.await?
		}
	}

	Ok(SendEmailResponse {
		success: true,
		message_id: message_id.to_string(),
		status: if scheduled_at.is_some() {
			"scheduled"
		} else {
			"sent"
		}
		.into(),
		timestamp,
		id: email_log_id.to_string(),
	})
}

#[cfg(test)]
mod tests {
	use chrono::TimeZone;

	use super::*;

	#[test]
	fn scheduled_only_when_more_than_five_seconds_ahead() {
		let now = Utc.with_ymd_and_hms(2026, 8, 5, 11, 52, 0).unwrap();
		assert_eq!(is_future_scheduled(None, now), None);
		assert_eq!(is_future_scheduled(Some("not a date"), now), None);
		assert_eq!(
			is_future_scheduled(Some("2026-08-05T11:52:05.000Z"), now),
			None
		);
		assert_eq!(
			is_future_scheduled(Some("2026-08-05T11:52:05.001Z"), now).as_deref(),
			Some("2026-08-05T11:52:05.001Z")
		);
		assert_eq!(
			is_future_scheduled(Some("2026-08-05T13:52:01+02:00"), now),
			None
		);
		assert_eq!(
			is_future_scheduled(Some("2026-08-05T14:52:01+02:00"), now).as_deref(),
			Some("2026-08-05T12:52:01.000Z")
		);
		assert_eq!(
			is_future_scheduled(Some("2026-08-06"), now).as_deref(),
			Some("2026-08-06T00:00:00.000Z")
		);
	}

	#[test]
	fn event_payloads_match_ts() {
		let sent = EmailSentEvent {
			organization_id: "o",
			email_log_id: "e",
			recipient_count: 2,
			credits_reserved: true,
			prepaid_charged: 0,
			timestamp: "t",
		};
		assert_eq!(
			serde_json::to_string(&sent).unwrap(),
			r#"{"organizationId":"o","emailLogId":"e","recipientCount":2,"creditsReserved":true,"prepaidCharged":0,"timestamp":"t"}"#
		);
		let scheduled = EmailScheduledEvent {
			organization_id: "o",
			email_log_id: "e",
			recipient_count: 1,
			scheduled_at: "s",
			timestamp: "t",
		};
		assert_eq!(
			serde_json::to_string(&scheduled).unwrap(),
			r#"{"organizationId":"o","emailLogId":"e","recipientCount":1,"scheduledAt":"s","timestamp":"t"}"#
		);
	}
}
