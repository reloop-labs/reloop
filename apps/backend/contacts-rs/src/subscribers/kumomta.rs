//! KumoMTA delivery records → contacts (`kumomta.subscriber.ts`).
//!
//! - Delivery → the recipient becomes a contact of the sending organization
//!   (created `subscribed` if new; a soft-deleted one is restored as it was).
//! - Bounce / AdminBounce → also suppressed (`blocked`, `hard_bounce`).
//! - Feedback → also suppressed (`spam_complaint`).
//! - Bounce or TransientFailure whose reply says the mailbox is full →
//!   suppressed with `mailbox_full`.
//! - Anything else is ignored.
//!
//! Same subject and queue group as TS (`kumomta.event`,
//! `contacts-kumomta-worker`), so both can share the load during cutover.
//!
//! **Trust.** The organization comes from the `email_log` row, never from the
//! record: a record whose `X-Org-ID` / `X-Domain-ID` (headers or meta)
//! contradict that row is skipped, and every write names the organization.
//! TS compared only the `X-Org-ID` header.
//!
//! **Consent.** An existing contact is never moved towards `subscribed`:
//! live contacts are left untouched, a restored tombstone keeps its
//! opt-out, and suppression only applies to `subscribed` contacts. Turning
//! every transactional recipient into a `subscribed` contact is TS behaviour
//! kept as is; whether that is right is an open product/legal question.
//!
//! **Redelivery.** Handling a record twice leaves the same rows; the second
//! run reports `created: false` and no new suppression.

use std::{collections::HashSet, sync::Arc};

use reloop_service::{
	bus::{Bus, events},
	email_address,
	kumomta::{ContactOutcome, KumoRecord, resolve_email_log_id},
};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::{sync::Semaphore, task::JoinHandle};

use super::db::{self, UpsertedContact};
use crate::state::AppState;

/// Queue group shared with the TS subscriber (distinct from logs', so both
/// services see every record).
pub const QUEUE: &str = "contacts-kumomta-worker";

/// Records handled against the database at once. The bus runs up to 32
/// handlers per subscription; the pool (10 connections) also serves the
/// API, so this keeps a bounce storm from starving requests. TS handled one
/// record at a time.
const DB_CONCURRENCY: usize = 4;

/// Recipients taken from one record's `to_emails` fallback. Kumo writes one
/// record per recipient, so this only bounds a malformed row.
const MAX_RECIPIENTS: usize = 1000;

/// `contact.auto_created`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactAutoCreated {
	pub contact_id: String,
	pub email: String,
	pub organization_id: String,
	pub email_log_id: String,
	pub created: bool,
}

/// `contact.deliverability_updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDeliverabilityUpdated {
	pub contact_id: String,
	pub email: String,
	pub organization_id: String,
	pub email_log_id: String,
	pub deliverability: &'static str,
	pub suppressed: bool,
}

/// What handling one record changed for one recipient, in publish order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientResult {
	pub auto_created: ContactAutoCreated,
	pub deliverability_updated: Option<ContactDeliverabilityUpdated>,
}

/// Subscribes to `kumomta.event` until shutdown. Never fails: NATS being
/// down is retried in the background by the bus.
pub fn spawn(state: AppState) -> JoinHandle<()> {
	let db = state.db.clone();
	let bus = state.bus.clone();
	let permits = Arc::new(Semaphore::new(DB_CONCURRENCY));
	state.bus.subscribe(
		events::KUMOMTA_EVENT,
		Some(QUEUE),
		move |record: KumoRecord| {
			let db = db.clone();
			let bus = bus.clone();
			let permits = permits.clone();
			async move {
				// Never closed, so this only waits.
				let _permit = permits.acquire_owned().await?;
				handle(&db, &bus, &record).await;
				Ok(())
			}
		},
	)
}

/// Processes one record and publishes its events. Errors are logged here,
/// like the TS `try/catch` around the whole handler.
pub async fn handle(db: &PgPool, bus: &Bus, record: &KumoRecord) {
	let results = match process(db, record).await {
		Ok(results) => results,
		Err(error) => {
			tracing::error!(
				error = format!("{error:#}"),
				kumomta_id = ?record.get("id"),
				r#type = ?record.get("type"),
				"[auto-contact] Unhandled error in KumoMTA contact subscriber"
			);
			return;
		}
	};
	for result in results {
		// Best effort, as in TS: the contact rows are already right.
		if let Err(error) = bus
			.publish(events::CONTACT_AUTO_CREATED, &result.auto_created)
			.await
		{
			tracing::warn!(
				error = format!("{error:#}"),
				"[auto-contact] publish failed"
			);
		}
		if let Some(updated) = &result.deliverability_updated
			&& let Err(error) = bus
				.publish(events::CONTACT_DELIVERABILITY_UPDATED, updated)
				.await
		{
			tracing::warn!(
				error = format!("{error:#}"),
				"[auto-contact] publish failed"
			);
		}
	}
}

/// Applies one record to the contacts of the organization that sent the
/// email, and returns the events to publish (one entry per recipient that
/// was processed). Recipients that fail are logged and skipped.
pub async fn process(db: &PgPool, record: &KumoRecord) -> anyhow::Result<Vec<RecipientResult>> {
	let kind = record.kind().unwrap_or_default();
	let Some(outcome) = record.contact_outcome() else {
		tracing::debug!(
			r#type = kind,
			"[auto-contact] Skipping non-actionable KumoMTA event"
		);
		return Ok(Vec::new());
	};

	let Some(email_log_id) = resolve_email_log_id(db, record).await? else {
		tracing::warn!(
			kumomta_id = ?record.get("id"),
			r#type = kind,
			"[auto-contact] Missing X-Email-Log-ID — cannot resolve org context, skipping"
		);
		return Ok(Vec::new());
	};

	let has_recipient = js_truthy(record.get("recipient"));
	let Some(email_log) = db::email_log_context(db, &email_log_id, !has_recipient).await? else {
		tracing::warn!(
			email_log_id,
			kumomta_id = ?record.get("id"),
			"[auto-contact] emailLog not found for ID — skipping contact upsert"
		);
		return Ok(Vec::new());
	};
	let organization_id = email_log.organization_id;

	if !record.claims_match(&organization_id, &email_log.domain_id) {
		tracing::warn!(
			email_log_id,
			organization_id,
			kumomta_id = ?record.get("id"),
			"[auto-contact] X-Org-ID / X-Domain-ID do not match the emailLog — skipping contact upsert"
		);
		return Ok(Vec::new());
	}

	let Some(user_id) = email_log.owner_id else {
		tracing::warn!(
			email_log_id,
			organization_id,
			"[auto-contact] Could not resolve a userId for org — skipping contact upsert"
		);
		return Ok(Vec::new());
	};

	let to_emails = email_log
		.to_emails
		.as_deref()
		.and_then(|text| serde_json::from_str::<Value>(text).ok());
	let recipients = recipients(record, has_recipient, to_emails.as_ref());
	if recipients.is_empty() {
		tracing::warn!(
			email_log_id,
			"[auto-contact] No recipient emails found — skipping"
		);
		return Ok(Vec::new());
	}

	let mut results = Vec::with_capacity(recipients.len());
	for email in recipients {
		match apply(db, &email, &organization_id, &user_id, outcome).await {
			Ok((contact, suppressed)) => {
				tracing::info!(
					contact_id = contact.id,
					organization_id,
					email_log_id,
					event_type = kind,
					deliverability = outcome.deliverability.as_str(),
					suppressed,
					created = contact.created,
					"[auto-contact] Processed {kind} event"
				);
				results.push(result_for(
					contact,
					email,
					&organization_id,
					&email_log_id,
					outcome,
					suppressed,
				));
			}
			Err(error) => {
				tracing::error!(
					email_log_id,
					event_type = kind,
					error = format!("{error:#}"),
					"[auto-contact] Failed to process recipient — continuing with others"
				);
				tracing::debug!(email, email_log_id, "[auto-contact] failed recipient");
			}
		}
	}
	Ok(results)
}

/// Upsert, then suppress when the outcome asks for it. A suppressing record
/// runs both in one transaction, so a bounced address never shows up as a
/// new `subscribed` contact in between (TS left that window open).
async fn apply(
	db: &PgPool,
	email: &str,
	organization_id: &str,
	user_id: &str,
	outcome: ContactOutcome,
) -> anyhow::Result<(UpsertedContact, bool)> {
	let Some(reason) = outcome.suppression else {
		let mut conn = db.acquire().await?;
		let contact = db::upsert_contact(&mut conn, email, organization_id, user_id).await?;
		return Ok((contact, false));
	};
	let mut tx = db.begin().await?;
	let contact = db::upsert_contact(&mut tx, email, organization_id, user_id).await?;
	let suppressed = db::suppress_contact(&mut tx, &contact.id, organization_id, reason).await?;
	tx.commit().await?;
	Ok((contact, suppressed))
}

fn result_for(
	contact: UpsertedContact,
	email: String,
	organization_id: &str,
	email_log_id: &str,
	outcome: ContactOutcome,
	suppressed: bool,
) -> RecipientResult {
	let deliverability = outcome.deliverability.as_str();
	let deliverability_updated =
		(deliverability != "delivered" || suppressed).then(|| ContactDeliverabilityUpdated {
			contact_id: contact.id.clone(),
			email: email.clone(),
			organization_id: organization_id.to_string(),
			email_log_id: email_log_id.to_string(),
			deliverability,
			suppressed,
		});
	RecipientResult {
		auto_created: ContactAutoCreated {
			contact_id: contact.id,
			email,
			organization_id: organization_id.to_string(),
			email_log_id: email_log_id.to_string(),
			created: contact.created,
		},
		deliverability_updated,
	}
}

/// The addresses a record is about, normalized (trimmed, lowercased),
/// without blanks or duplicates: `event.recipient ? [event.recipient] :
/// toEmails`. A truthy recipient that is not a string yields nothing, as in
/// TS. Addresses longer than the column are dropped (TS failed the insert).
pub fn recipients(
	record: &KumoRecord,
	has_recipient: bool,
	to_emails: Option<&Value>,
) -> Vec<String> {
	let listed: Vec<String> = if has_recipient {
		record
			.get("recipient")
			.map(|r| email_address::normalize_list(std::slice::from_ref(r)))
			.unwrap_or_default()
	} else {
		match to_emails {
			Some(Value::Array(list)) => {
				email_address::normalize_list(list.iter().take(MAX_RECIPIENTS))
			}
			_ => Vec::new(),
		}
	};
	let mut seen = HashSet::with_capacity(listed.len());
	listed
		.into_iter()
		.filter(|email| email_address::js_length(email) <= email_address::MAX_EMAIL_LENGTH)
		.filter(|email| seen.insert(email.clone()))
		.collect()
}

/// JavaScript truthiness of an optional JSON value.
fn js_truthy(value: Option<&Value>) -> bool {
	match value {
		None | Some(Value::Null) => false,
		Some(Value::Bool(b)) => *b,
		Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
		Some(Value::String(s)) => !s.is_empty(),
		Some(Value::Array(_) | Value::Object(_)) => true,
	}
}

#[cfg(test)]
mod tests {
	use reloop_service::kumomta::{Deliverability, SuppressionReason};
	use serde_json::json;

	use super::*;

	fn record(value: Value) -> KumoRecord {
		KumoRecord(value)
	}

	fn pick(value: Value, to: Option<Value>) -> Vec<String> {
		let r = record(value);
		let has = js_truthy(r.get("recipient"));
		recipients(&r, has, to.as_ref())
	}

	#[test]
	fn recipient_wins_and_is_normalized() {
		assert_eq!(
			pick(
				json!({ "recipient": "  Bob@X.COM " }),
				Some(json!(["a@b.c"]))
			),
			vec!["bob@x.com"]
		);
	}

	#[test]
	fn falls_back_to_to_emails_only_without_a_recipient() {
		let to = Some(json!(["A@b.c", "a@B.c", 5, "", "  ", "d@e.f"]));
		assert_eq!(pick(json!({}), to.clone()), vec!["a@b.c", "d@e.f"]);
		assert_eq!(
			pick(json!({ "recipient": "" }), to.clone()),
			vec!["a@b.c", "d@e.f"]
		);
		assert_eq!(
			pick(json!({ "recipient": null }), to.clone()),
			vec!["a@b.c", "d@e.f"]
		);
		// Truthy but not a string: TS took `[recipient]` and dropped it.
		assert!(pick(json!({ "recipient": 7 }), to.clone()).is_empty());
		assert!(pick(json!({ "recipient": {} }), to).is_empty());
		assert!(pick(json!({}), Some(json!({ "a": "b@c.d" }))).is_empty());
		assert!(pick(json!({}), None).is_empty());
	}

	#[test]
	fn drops_addresses_longer_than_the_column_and_caps_the_list() {
		let long = format!("{}@x.io", "a".repeat(260));
		assert!(pick(json!({ "recipient": long }), None).is_empty());
		let many: Vec<String> = (0..MAX_RECIPIENTS + 50)
			.map(|i| format!("u{i}@x.io"))
			.collect();
		assert_eq!(pick(json!({}), Some(json!(many))).len(), MAX_RECIPIENTS);
	}

	#[test]
	fn js_truthiness() {
		assert!(!js_truthy(None));
		assert!(!js_truthy(Some(&json!(0))));
		assert!(!js_truthy(Some(&json!(false))));
		assert!(!js_truthy(Some(&json!(""))));
		assert!(js_truthy(Some(&json!("x"))));
		assert!(js_truthy(Some(&json!([]))));
	}

	#[test]
	fn deliverability_event_only_when_not_delivered_or_suppressed() {
		let contact = || UpsertedContact {
			id: "con_1".into(),
			created: true,
		};
		let delivered = ContactOutcome {
			deliverability: Deliverability::Delivered,
			suppression: None,
		};
		let r = result_for(contact(), "a@b.c".into(), "org", "eml", delivered, false);
		assert!(r.deliverability_updated.is_none());
		assert!(r.auto_created.created);

		let bounced = ContactOutcome {
			deliverability: Deliverability::Bounced,
			suppression: Some(SuppressionReason::HardBounce),
		};
		let r = result_for(contact(), "a@b.c".into(), "org", "eml", bounced, false);
		let updated = r.deliverability_updated.unwrap();
		assert_eq!(updated.deliverability, "bounced");
		assert!(!updated.suppressed);
	}

	#[test]
	fn payloads_serialize_like_ts() {
		let r = result_for(
			UpsertedContact {
				id: "con_1".into(),
				created: false,
			},
			"a@b.c".into(),
			"org_1",
			"eml_1",
			ContactOutcome {
				deliverability: Deliverability::Spam,
				suppression: Some(SuppressionReason::SpamComplaint),
			},
			true,
		);
		assert_eq!(
			serde_json::to_value(&r.auto_created).unwrap(),
			json!({"contactId":"con_1","email":"a@b.c","organizationId":"org_1","emailLogId":"eml_1","created":false})
		);
		assert_eq!(
			serde_json::to_value(r.deliverability_updated.unwrap()).unwrap(),
			json!({"contactId":"con_1","email":"a@b.c","organizationId":"org_1","emailLogId":"eml_1","deliverability":"spam","suppressed":true})
		);
	}
}
