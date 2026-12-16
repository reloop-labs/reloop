//! `abuse.suspected` (queue group `admin-slack-worker`, so each event is
//! handled once across replicas):
//!
//! 1. every event is stored in `abuse_event` (cleaned and bounded). The
//!    body excerpt and URLs are kept only for blocked, strong or phishing
//!    events, URLs without their query or fragment; `retention` clears them
//!    after 30 days (dismissed / allowed) or 90 days (all). Reputation
//!    events (bounce / complaint rates, published on every bounce while a
//!    domain is over its rate) are stored once per organization and reason
//!    per hour,
//! 2. unless `ABUSE_AUTO_RESTRICT=false`, an active organization is
//!    restricted on strong evidence or after
//!    `ABUSE_RESTRICT_BLOCKED_THRESHOLD` open blocked sends within an hour
//!    (`routes::abuse::service::auto_escalate`), then `organization.restricted`
//!    is published,
//! 3. a Slack alert, de-duplicated per organization for 15 minutes (key
//!    `admin:slack:abuse:<orgId>`) except when the event restricted the
//!    organization, which always alerts.

use reloop_service::bus::events;
use serde::Deserialize;

use crate::{
	cache::first_within,
	routes::abuse::{
		NewAbuseEvent, insert_event,
		rules::{self, DEFAULT_CUSTOMER_MESSAGE},
		service::{self, AutoRestriction},
	},
	slack::{AbuseAction, AbuseAlert, AbuseSeverity},
	state::AppState,
};

const DEDUP_TTL_SECONDS: u64 = 15 * 60;
/// One stored reputation event per organization and reason per hour.
const REPUTATION_DEDUP_SECONDS: u64 = 60 * 60;

/// `AbuseSuspectedPayload`. The fields after `action` are optional: older
/// publishers (and reputation escalations) leave them out.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbuseSuspected {
	pub organization_id: String,
	#[serde(default)]
	pub email_log_id: Option<String>,
	#[serde(default)]
	pub from_email: String,
	#[serde(default)]
	pub subject: String,
	#[serde(default)]
	pub recipient_count: f64,
	pub severity: AbuseSeverity,
	#[serde(default)]
	pub reasons: Vec<String>,
	pub action: AbuseAction,
	#[serde(default)]
	pub source: Option<String>,
	#[serde(default)]
	pub urls: Vec<String>,
	#[serde(default)]
	pub body_excerpt: Option<String>,
	#[serde(default)]
	pub strong_evidence: bool,
	#[serde(default)]
	pub evidence: Vec<String>,
}

/// The row to store for `payload`, cleaned and bounded. The body excerpt
/// and URLs only when [`rules::keeps_content`], URLs redacted.
pub fn to_event(payload: &AbuseSuspected) -> NewAbuseEvent {
	let reasons = rules::clean_list(&payload.reasons, rules::MAX_CODES, rules::MAX_CODE_CHARS);
	let recipient_count = payload.recipient_count;
	let action = match payload.action {
		AbuseAction::Blocked => "blocked",
		AbuseAction::Allowed => "allowed",
	};
	let keep_content = rules::keeps_content(action, payload.strong_evidence, &reasons);
	let urls: Vec<String> = if keep_content {
		let redacted: Vec<String> = payload.urls.iter().map(|u| rules::redact_url(u)).collect();
		rules::clean_list(&redacted, rules::MAX_URLS, rules::MAX_URL_CHARS)
	} else {
		Vec::new()
	};
	NewAbuseEvent {
		organization_id: payload.organization_id.trim().to_string(),
		email_log_id: payload
			.email_log_id
			.as_deref()
			.and_then(|id| rules::clean_text(id, 64)),
		source: rules::infer_source(payload.source.as_deref(), &reasons),
		severity: match payload.severity {
			AbuseSeverity::Medium => "medium",
			AbuseSeverity::High => "high",
		},
		action,
		strong_evidence: payload.strong_evidence,
		evidence: rules::clean_list(&payload.evidence, rules::MAX_CODES, rules::MAX_CODE_CHARS),
		reasons,
		from_email: rules::clean_text(&payload.from_email, rules::MAX_FROM_CHARS),
		subject: rules::clean_text(&payload.subject, rules::MAX_SUBJECT_CHARS),
		recipient_count: (recipient_count.is_finite() && recipient_count >= 0.0)
			.then(|| recipient_count.min(i32::MAX as f64) as i32),
		urls,
		body_excerpt: payload
			.body_excerpt
			.as_deref()
			.filter(|_| keep_content)
			.and_then(|text| rules::clean_text(text, rules::MAX_EXCERPT_CHARS)),
	}
}

/// `abuse:event:reputation:<org>:<reasons>`, reasons without their detail
/// (`reputation_block:bounce_rate` → `reputation_block`), sorted.
fn reputation_dedup_key(event: &NewAbuseEvent) -> String {
	let mut kinds: Vec<&str> = event
		.reasons
		.iter()
		.map(|r| r.split(':').next().unwrap_or_default())
		.collect();
	kinds.sort_unstable();
	kinds.dedup();
	format!(
		"abuse:event:reputation:{}:{}",
		event.organization_id,
		kinds.join(",")
	)
}

fn alert(
	payload: AbuseSuspected,
	event: &NewAbuseEvent,
	org_name: Option<String>,
	restriction: Option<&AutoRestriction>,
) -> AbuseAlert {
	AbuseAlert {
		organization_id: payload.organization_id,
		email_log_id: payload.email_log_id,
		from_email: payload.from_email,
		subject: payload.subject,
		recipient_count: payload.recipient_count as i64,
		severity: payload.severity,
		reasons: payload.reasons,
		action: payload.action,
		org_name,
		strong_evidence: event.strong_evidence,
		evidence: event.evidence.clone(),
		auto_restricted: restriction.map(|r| r.reason.clone()),
	}
}

async fn handle(state: &AppState, payload: AbuseSuspected) -> anyhow::Result<()> {
	let event = to_event(&payload);
	if event.organization_id.is_empty() {
		tracing::warn!("abuse.suspected without an organization id, skipping");
		return Ok(());
	}
	let now = service::now_utc();

	// Reputation events repeat on every bounce while a domain is over its
	// rate: store the first per organization and reason each hour.
	let store = event.source != rules::Source::Reputation
		|| first_within(
			&state.cache,
			&reputation_dedup_key(&event),
			REPUTATION_DEDUP_SECONDS,
		)
		.await;

	// 1. The log. A failure here is logged; the Slack alert still goes out.
	let inserted = if store {
		insert_event(&state.db, &event, now).await
	} else {
		Ok(Some(String::new()))
	};
	match inserted {
		Ok(Some(_)) => {}
		Ok(None) => {
			tracing::warn!(
				organization_id = %event.organization_id,
				"abuse.suspected for an unknown organization, skipping"
			);
			return Ok(());
		}
		Err(error) => tracing::error!(
			error = %error,
			organization_id = %event.organization_id,
			"Could not store abuse event"
		),
	}

	// 2. Escalation.
	let restriction = if state.config.abuse_auto_restrict {
		match service::auto_escalate(
			&state.db,
			&event,
			state.config.abuse_restrict_blocked_threshold,
			now,
		)
		.await
		{
			Ok(restriction) => restriction,
			Err(error) => {
				tracing::error!(
					error = %error,
					organization_id = %event.organization_id,
					"Abuse escalation failed"
				);
				None
			}
		}
	} else {
		None
	};
	if let Some(restriction) = &restriction {
		tracing::warn!(
			organization_id = %event.organization_id,
			reason = %restriction.reason,
			"Organization restricted automatically for abuse"
		);
		service::publish_restricted(
			&state.bus,
			&event.organization_id,
			DEFAULT_CUSTOMER_MESSAGE,
			"auto",
			&event.reasons,
			now,
		)
		.await;
	}

	// 3. Slack.
	let key = format!("slack:abuse:{}", event.organization_id);
	if restriction.is_none() && !first_within(&state.cache, &key, DEDUP_TTL_SECONDS).await {
		tracing::warn!(
			organization_id = %event.organization_id,
			"Duplicate abuse Slack alert, skipping"
		);
		return Ok(());
	}
	let org_name =
		match sqlx::query_scalar::<_, String>("SELECT name FROM organization WHERE id = $1")
			.bind(&event.organization_id)
			.fetch_optional(&state.db)
			.await
		{
			Ok(name) => name,
			Err(error) => {
				tracing::warn!(
					error = %error,
					organization_id = %event.organization_id,
					"Could not enrich abuse Slack alert from database"
				);
				None
			}
		};
	state
		.slack
		.send_abuse(&alert(payload, &event, org_name, restriction.as_ref()))
		.await;
	Ok(())
}

pub fn spawn(state: &AppState) {
	let state = state.clone();
	state.bus.clone().subscribe(
		events::ABUSE_SUSPECTED,
		Some("admin-slack-worker"),
		move |payload: AbuseSuspected| {
			let state = state.clone();
			async move { handle(&state, payload).await }
		},
	);
	tracing::info!("Abuse-suspected subscriber registered (log, escalation, Slack)");
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::routes::abuse::rules::Source;

	#[test]
	fn decodes_the_legacy_bus_payload() {
		let payload: AbuseSuspected = serde_json::from_str(
			r#"{"organizationId":"org_1","emailLogId":null,"fromEmail":"a@b.co",
			"subject":"Hi","recipientCount":3,"severity":"high","reasons":["x"],
			"action":"blocked","timestamp":"2026-01-01T00:00:00.000Z"}"#,
		)
		.unwrap();
		let event = to_event(&payload);
		assert_eq!(event.source, Source::Api);
		assert!(!event.strong_evidence);
		assert!(event.urls.is_empty());
		let alert = alert(payload, &event, Some("Org".into()), None);
		assert_eq!(alert.recipient_count, 3);
		assert_eq!(alert.severity, AbuseSeverity::High);
		assert_eq!(alert.action, AbuseAction::Blocked);
		assert_eq!(alert.email_log_id, None);
		assert_eq!(alert.org_name.as_deref(), Some("Org"));
		assert_eq!(alert.auto_restricted, None);
	}

	#[test]
	fn decodes_and_bounds_the_extended_payload() {
		let urls: Vec<String> = (0..70).map(|i| format!("https://x{i}.test/")).collect();
		let payload: AbuseSuspected = serde_json::from_value(serde_json::json!({
			"organizationId": " org_1 ",
			"emailLogId": "eml_1",
			"fromEmail": "a@b.co",
			"subject": "Verify\u{0}",
			"recipientCount": 2,
			"severity": "high",
			"reasons": ["credential_harvest", "credential_harvest"],
			"action": "blocked",
			"source": "smtp",
			"urls": urls,
			"bodyExcerpt": "x".repeat(3000),
			"strongEvidence": true,
			"evidence": ["credential_form", "lookalike_link:paypa1.test"],
			"timestamp": "2026-01-01T00:00:00.000Z",
		}))
		.unwrap();
		let event = to_event(&payload);
		assert_eq!(event.organization_id, "org_1");
		assert_eq!(event.source, Source::Smtp);
		assert_eq!(event.subject.as_deref(), Some("Verify"));
		assert_eq!(event.reasons, vec!["credential_harvest"]);
		assert_eq!(event.urls.len(), rules::MAX_URLS);
		assert_eq!(event.urls[0], "https://x0.test/");
		assert_eq!(
			event.body_excerpt.as_ref().unwrap().chars().count(),
			rules::MAX_EXCERPT_CHARS
		);
		assert!(event.strong_evidence);
		assert_eq!(event.recipient_count, Some(2));
	}

	#[test]
	fn only_phishing_events_keep_content_and_urls_lose_tokens() {
		let event = |reasons: serde_json::Value, action: &str| {
			let payload: AbuseSuspected = serde_json::from_value(serde_json::json!({
				"organizationId": "org_1",
				"fromEmail": "news@acme.com",
				"subject": "Weekly",
				"recipientCount": 40,
				"severity": "medium",
				"reasons": reasons,
				"action": action,
				"source": "api",
				"urls": ["https://acme.com/magic?token=secret#x", "https://u:p@other.test/p?q=1"],
				"bodyExcerpt": "Your code is 123456",
			}))
			.unwrap();
			to_event(&payload)
		};
		let bulk = event(serde_json::json!(["bulk_recipients"]), "allowed");
		assert!(bulk.urls.is_empty());
		assert_eq!(bulk.body_excerpt, None);
		assert_eq!(bulk.subject.as_deref(), Some("Weekly"));

		let phish = event(serde_json::json!(["phish:link_text_mismatch"]), "allowed");
		assert_eq!(
			phish.urls,
			vec!["https://acme.com/magic", "https://other.test/p"]
		);
		assert!(phish.body_excerpt.is_some());
		assert!(
			!event(serde_json::json!(["sms_gateway"]), "blocked")
				.urls
				.is_empty()
		);
	}

	#[test]
	fn reputation_events_dedup_by_reason_kind() {
		let mut event = to_event(
			&serde_json::from_value::<AbuseSuspected>(serde_json::json!({
				"organizationId": "org_1",
				"severity": "medium",
				"reasons": ["reputation_warn:bounce_rate:6.1%", "window_24h:x"],
				"action": "allowed",
			}))
			.unwrap(),
		);
		let key = reputation_dedup_key(&event);
		assert_eq!(
			key,
			"abuse:event:reputation:org_1:reputation_warn,window_24h"
		);
		event.reasons = vec![
			"window_24h:y".into(),
			"reputation_warn:bounce_rate:7%".into(),
		];
		assert_eq!(reputation_dedup_key(&event), key);
	}

	#[test]
	fn reputation_escalations_are_recognised() {
		let payload: AbuseSuspected = serde_json::from_value(serde_json::json!({
			"organizationId": "org_1",
			"fromEmail": "",
			"subject": "",
			"recipientCount": 1,
			"severity": "high",
			"reasons": ["reputation_block:bounce_rate", "window_24h:x"],
			"action": "blocked",
		}))
		.unwrap();
		let event = to_event(&payload);
		assert_eq!(event.source, Source::Reputation);
		assert_eq!(event.from_email, None);
	}
}
