//! `subscribers/abuse-suspected.subscriber.ts`: on `events::ABUSE_SUSPECTED`
//! (queue group `admin-slack-worker`), a suspected-scam Slack alert,
//! de-duplicated per organization for 15 minutes (key
//! `admin:slack:abuse:<orgId>`) and enriched with the organization name.

use reloop_service::bus::events;
use serde::Deserialize;

use crate::{
	cache::first_within,
	slack::{AbuseAction, AbuseAlert, AbuseSeverity},
	state::AppState,
};

const DEDUP_TTL_SECONDS: u64 = 15 * 60;

/// `AbuseSuspectedPayload`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbuseSuspected {
	pub organization_id: String,
	#[serde(default)]
	pub email_log_id: Option<String>,
	pub from_email: String,
	#[serde(default)]
	pub subject: String,
	pub recipient_count: f64,
	pub severity: AbuseSeverity,
	#[serde(default)]
	pub reasons: Vec<String>,
	pub action: AbuseAction,
}

fn alert(payload: AbuseSuspected, org_name: Option<String>) -> AbuseAlert {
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
	}
}

pub fn spawn(state: &AppState) {
	let state = state.clone();
	state.bus.clone().subscribe(
		events::ABUSE_SUSPECTED,
		Some("admin-slack-worker"),
		move |payload: AbuseSuspected| {
			let state = state.clone();
			async move {
				let key = format!("slack:abuse:{}", payload.organization_id);
				if !first_within(&state.cache, &key, DEDUP_TTL_SECONDS).await {
					tracing::warn!(
						organization_id = %payload.organization_id,
						"Duplicate abuse Slack alert, skipping"
					);
					return Ok(());
				}
				let org_name = match sqlx::query_scalar::<_, String>(
					"SELECT name FROM organization WHERE id = $1",
				)
				.bind(&payload.organization_id)
				.fetch_optional(&state.db)
				.await
				{
					Ok(name) => name,
					Err(error) => {
						tracing::warn!(
							error = %error,
							organization_id = %payload.organization_id,
							"Could not enrich abuse Slack alert from database"
						);
						None
					}
				};
				state.slack.send_abuse(&alert(payload, org_name)).await;
				Ok(())
			}
		},
	);
	tracing::info!("Slack abuse-suspected subscriber registered");
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_the_bus_payload() {
		let payload: AbuseSuspected = serde_json::from_str(
			r#"{"organizationId":"org_1","emailLogId":null,"fromEmail":"a@b.co",
			"subject":"Hi","recipientCount":3,"severity":"high","reasons":["x"],
			"action":"blocked","timestamp":"2026-01-01T00:00:00.000Z"}"#,
		)
		.unwrap();
		let alert = alert(payload, Some("Org".into()));
		assert_eq!(alert.recipient_count, 3);
		assert_eq!(alert.severity, AbuseSeverity::High);
		assert_eq!(alert.action, AbuseAction::Blocked);
		assert_eq!(alert.email_log_id, None);
		assert_eq!(alert.org_name.as_deref(), Some("Org"));
	}
}
