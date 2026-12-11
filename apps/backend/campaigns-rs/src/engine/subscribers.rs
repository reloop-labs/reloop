//! Engagement stats from the bus (`subscribers/campaign.subscriber.ts`).
//! Same subjects and queue group as TS, so during a cutover each event is
//! handled by exactly one of the two services.
//!
//! Each update is one guarded statement (first open/click/delivery only;
//! failure only from `sent`) with the counter in the same statement. Unlike
//! TS, the organization an event claims must be the recipient's: the
//! `email.*` payloads carry `organizationId`, and Kumo records may carry an
//! `X-Org-ID` header, which travels with the message and is not trusted on
//! its own (RUST.md: identity comes from the database).

use reloop_service::bus::{Bus, events};
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::{
	claim::{now, truncate_error},
	complete::maybe_complete,
};

pub const QUEUE_GROUP: &str = "campaign-stats-workers";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailEvent {
	pub email_log_id: String,
	#[serde(default)]
	pub organization_id: Option<String>,
	#[serde(default)]
	pub error_message: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum Stamp {
	Opened,
	Clicked,
	Delivered,
}

impl Stamp {
	fn columns(self) -> (&'static str, &'static str) {
		match self {
			Self::Opened => ("opened_at", "opened_count"),
			Self::Clicked => ("clicked_at", "clicked_count"),
			Self::Delivered => ("delivered_at", "delivered_count"),
		}
	}
}

/// `recordOpen` / `recordClick` / `recordDelivery`: stamp the first one
/// and count it. Returns whether anything changed.
pub async fn record_stamp(
	db: &PgPool,
	stamp: Stamp,
	email_log_id: &str,
	organization_id: Option<&str>,
) -> sqlx::Result<bool> {
	let (at, count) = stamp.columns();
	let row = sqlx::query(&format!(
		"WITH hit AS (
			UPDATE campaign_recipient SET {at} = $3, updated_at = $3
			WHERE email_log_id = $1 AND {at} IS NULL
			  AND ($2::text IS NULL OR organization_id = $2)
			RETURNING campaign_id
		 )
		 UPDATE campaign SET {count} = {count} + 1, updated_at = $3
		 WHERE id IN (SELECT campaign_id FROM hit)
		 RETURNING id"
	))
	.bind(email_log_id)
	.bind(organization_id)
	.bind(now())
	.fetch_optional(db)
	.await?;
	Ok(row.is_some())
}

/// `recordFailure`: a `sent` recipient whose mail bounced or failed later.
pub async fn record_failure(
	db: &PgPool,
	email_log_id: &str,
	organization_id: Option<&str>,
	message: &str,
) -> sqlx::Result<bool> {
	let message = truncate_error(message);
	let campaign_id: Option<String> = sqlx::query_scalar(
		"WITH hit AS (
			UPDATE campaign_recipient SET status = 'failed', error = $3, updated_at = $4
			WHERE email_log_id = $1 AND status = 'sent'
			  AND ($2::text IS NULL OR organization_id = $2)
			RETURNING campaign_id
		 )
		 UPDATE campaign SET failed_count = failed_count + 1, last_error = $3, updated_at = $4
		 WHERE id IN (SELECT campaign_id FROM hit)
		 RETURNING id",
	)
	.bind(email_log_id)
	.bind(organization_id)
	.bind(&message)
	.bind(now())
	.fetch_optional(db)
	.await?;
	let Some(campaign_id) = campaign_id else {
		return Ok(false);
	};
	maybe_complete(db, &campaign_id).await?;
	Ok(true)
}

/// A string field of `headers` or `meta`.
fn kumo_field<'a>(event: &'a Value, name: &str) -> Option<&'a Value> {
	["headers", "meta"]
		.into_iter()
		.filter_map(|key| event.get(key).and_then(|v| v.get(name)))
		.find(|v| !v.is_null() && v.as_str() != Some(""))
}

/// What a Kumo record means for campaigns.
#[derive(Debug, PartialEq, Eq)]
pub enum KumoAction<'a> {
	Delivered {
		email_log_id: &'a str,
		organization_id: Option<&'a str>,
	},
	Failed {
		email_log_id: &'a str,
		organization_id: Option<&'a str>,
		kind: &'a str,
	},
	Ignore,
}

/// Pure mapping of a Kumo log record. An `X-Org-ID` that is not a string
/// makes the record untrusted (ignored).
pub fn kumo_action(event: &Value) -> KumoAction<'_> {
	let Some(email_log_id) = kumo_field(event, "X-Email-Log-ID").and_then(Value::as_str) else {
		return KumoAction::Ignore;
	};
	let organization_id = match kumo_field(event, "X-Org-ID") {
		None => None,
		Some(Value::String(org)) => Some(org.as_str()),
		Some(_) => return KumoAction::Ignore,
	};
	match event.get("type").and_then(Value::as_str) {
		Some("Delivery") => KumoAction::Delivered {
			email_log_id,
			organization_id,
		},
		Some(kind @ ("Bounce" | "AdminBounce" | "OOB" | "Expiration")) => KumoAction::Failed {
			email_log_id,
			organization_id,
			kind,
		},
		_ => KumoAction::Ignore,
	}
}

/// Registers the four subscribers. They run until the runtime stops.
pub fn spawn(bus: &Bus, db: &PgPool) -> Vec<JoinHandle<()>> {
	let group = Some(QUEUE_GROUP);
	let stamp = |subject: &'static str, stamp: Stamp| {
		let db = db.clone();
		bus.subscribe(subject, group, move |event: EmailEvent| {
			let db = db.clone();
			async move {
				record_stamp(
					&db,
					stamp,
					&event.email_log_id,
					event.organization_id.as_deref(),
				)
				.await?;
				Ok(())
			}
		})
	};
	let mut handles = vec![
		stamp(events::EMAIL_OPENED, Stamp::Opened),
		stamp(events::EMAIL_CLICKED, Stamp::Clicked),
	];
	handles.push({
		let db = db.clone();
		bus.subscribe(events::EMAIL_FAILED, group, move |event: EmailEvent| {
			let db = db.clone();
			async move {
				record_failure(
					&db,
					&event.email_log_id,
					event.organization_id.as_deref(),
					event.error_message.as_deref().unwrap_or_default(),
				)
				.await?;
				Ok(())
			}
		})
	});
	handles.push({
		let db = db.clone();
		bus.subscribe(events::KUMOMTA_EVENT, group, move |event: Value| {
			let db = db.clone();
			async move {
				match kumo_action(&event) {
					KumoAction::Delivered {
						email_log_id,
						organization_id,
					} => {
						record_stamp(&db, Stamp::Delivered, email_log_id, organization_id).await?;
					}
					KumoAction::Failed {
						email_log_id,
						organization_id,
						kind,
					} => {
						record_failure(&db, email_log_id, organization_id, kind).await?;
					}
					KumoAction::Ignore => {}
				}
				Ok(())
			}
		})
	});
	handles
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn maps_kumo_records() {
		let e = json!({"type": "Delivery", "headers": {"X-Email-Log-ID": "log_1"}});
		assert_eq!(
			kumo_action(&e),
			KumoAction::Delivered {
				email_log_id: "log_1",
				organization_id: None
			}
		);
		let e = json!({"type": "Bounce", "headers": {"X-Email-Log-ID": ""}, "meta": {"X-Email-Log-ID": "log_2", "X-Org-ID": "org_1"}});
		assert_eq!(
			kumo_action(&e),
			KumoAction::Failed {
				email_log_id: "log_2",
				organization_id: Some("org_1"),
				kind: "Bounce"
			}
		);
		for kind in ["AdminBounce", "OOB", "Expiration"] {
			let e = json!({"type": kind, "headers": {"X-Email-Log-ID": "l"}});
			assert!(
				matches!(kumo_action(&e), KumoAction::Failed { .. }),
				"{kind}"
			);
		}
		for e in [
			json!({"type": "Reception", "headers": {"X-Email-Log-ID": "l"}}),
			json!({"type": "Delivery"}),
			json!({"type": "Delivery", "headers": {"X-Email-Log-ID": "l", "X-Org-ID": 5}}),
		] {
			assert_eq!(kumo_action(&e), KumoAction::Ignore, "{e}");
		}
	}

	#[test]
	fn email_events_decode() {
		let e: EmailEvent = serde_json::from_value(json!({
			"organizationId": "org_1", "emailLogId": "log_1", "emailEventId": "ev", "timestamp": "t"
		}))
		.unwrap();
		assert_eq!(e.email_log_id, "log_1");
		assert_eq!(e.organization_id.as_deref(), Some("org_1"));
	}
}
