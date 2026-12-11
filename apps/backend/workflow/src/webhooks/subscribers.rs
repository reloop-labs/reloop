//! Bus events → webhook dispatch (`subscribers/webhook.subscriber.ts`), all
//! in the `webhook-dispatcher` queue group so one replica (TS or Rust)
//! handles each message.
//!
//! Bus payloads name an organization, but anything that can publish on NATS
//! could name any organization. Webhooks go to the organization that owns
//! the referenced row, so it is checked against the database and a mismatch
//! is dropped. Manual triggers (`webhook.triggered`) have no row; they are
//! marked `source: "manual"` in the envelope instead.

use std::future::Future;

use reloop_service::{
	bus::events as bus_events,
	kumomta::{KumoRecord, resolve_email_log_id},
};
use reloop_webhook_delivery::constants::WEBHOOK_DISPATCHER_QUEUE_GROUP;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use tokio::task::JoinHandle;

use super::{
	Deps,
	dispatcher::{DispatchInput, dispatch},
	events::{self, ContactData, EmailData, EmailError, InboundEmailReceived},
	store::{self, OwnedTable},
};

/// Subjects `reloop_service::bus::events` does not list yet.
pub mod subjects {
	pub const DOMAIN_VERIFIED: &str = "domain.verified";
	pub const DOMAIN_CREATED: &str = "domain.created";
	pub const DOMAIN_UPDATED: &str = "domain.updated";
	pub const DOMAIN_DELETED: &str = "domain.deleted";
	pub const DOMAIN_UNDELETED: &str = "domain.undelete";
	pub const INBOUND_EMAIL_RECEIVED: &str = "inbox.inbound_received";
}

// ── Payloads (`packages/bus/src/types.ts`) ───────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTriggered {
	pub event: String,
	#[serde(default)]
	pub payload: Option<Map<String, Value>>,
	#[serde(default)]
	pub organization_id: Option<String>,
	#[serde(default)]
	pub user_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainEvent {
	pub domain_id: String,
	pub organization_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyEvent {
	#[serde(rename = "api_key_id")]
	pub api_key_id: String,
	pub organization_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactLifecycle {
	pub organization_id: String,
	pub contact_id: String,
	pub email: String,
	#[serde(default)]
	pub first_name: Option<String>,
	#[serde(default)]
	pub last_name: Option<String>,
	pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactAutoCreated {
	pub contact_id: String,
	pub email: String,
	pub organization_id: String,
	pub created: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDeliverabilityUpdated {
	pub contact_id: String,
	pub email: String,
	pub organization_id: String,
	pub email_log_id: String,
	pub deliverability: String,
	pub suppressed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactGroupLifecycle {
	pub organization_id: String,
	pub group_id: String,
	pub name: String,
}

/// `email.sent` / `email.scheduled` / `email.opened` / `email.clicked` /
/// `email.failed`: the fields each needs.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailEvent {
	pub organization_id: String,
	pub email_log_id: String,
	#[serde(default)]
	pub email_event_id: Option<String>,
	#[serde(default)]
	pub scheduled_at: Option<Value>,
	#[serde(default)]
	pub url: Option<String>,
	#[serde(default)]
	pub error_message: Option<String>,
}

// ── Ownership ────────────────────────────────────────────────────────────

fn log_org_mismatch(event: &str, id: &str, claimed: &str) {
	tracing::warn!(
		event,
		id,
		claimed_organization_id = claimed,
		"bus event organization doesn't own the referenced row; dropped"
	);
}

/// `ownedByOrg`: a row owned by another organization is a mismatch; a
/// missing row is only accepted for the delete event itself.
pub async fn owned_by_org(
	deps: &Deps,
	table: OwnedTable,
	id: &str,
	organization_id: &str,
	is_delete: bool,
) -> anyhow::Result<bool> {
	let ok = match store::owner_of(&deps.db, table, id).await? {
		Some(owner) => owner.as_deref() == Some(organization_id),
		None => is_delete,
	};
	if !ok {
		log_org_mismatch(table.label(), id, organization_id);
	}
	Ok(ok)
}

/// `emailLogForEvent`: the email, if it belongs to the claimed organization.
pub async fn email_for_event(
	deps: &Deps,
	event: &str,
	email_log_id: &str,
	organization_id: &str,
) -> anyhow::Result<Option<store::EmailRow>> {
	let Some(email) = store::email_row(&deps.db, email_log_id).await? else {
		tracing::warn!(
			event,
			email_log_id,
			"email log not found for webhook dispatch"
		);
		return Ok(None);
	};
	if email.organization_id != organization_id {
		log_org_mismatch(event, email_log_id, organization_id);
		return Ok(None);
	}
	Ok(Some(email))
}

/// `domainDataFromBus`: data for a domain event, unless another org owns it.
pub async fn domain_data_for_event(
	deps: &Deps,
	event: &str,
	payload: &DomainEvent,
) -> anyhow::Result<Option<(String, String, Option<String>)>> {
	match store::domain_row(&deps.db, &payload.domain_id).await? {
		Some(row) if row.organization_id == payload.organization_id => {
			Ok(Some((row.id, row.domain, row.status)))
		}
		_ => {
			log_org_mismatch(event, &payload.domain_id, &payload.organization_id);
			Ok(None)
		}
	}
}

fn email_data(
	email: &store::EmailRow,
	status: Option<&str>,
	error: Option<EmailError>,
	url: Option<&str>,
) -> Map<String, Value> {
	events::email_data(EmailData {
		email_id: &email.id,
		from: &email.from_email,
		to: &email.to_emails,
		subject: email.subject.as_deref(),
		status: status.unwrap_or(&email.status),
		error,
		url,
	})
}

fn input(
	event_type: &str,
	data: Map<String, Value>,
	organization_id: &str,
	source: &'static str,
	idempotency_key: Option<String>,
) -> DispatchInput {
	DispatchInput {
		event_type: event_type.to_string(),
		data,
		organization_id: organization_id.to_string(),
		source,
		idempotency_key,
		user_id: None,
	}
}

// ── Handlers ─────────────────────────────────────────────────────────────

pub async fn on_webhook_triggered(deps: &Deps, payload: WebhookTriggered) -> anyhow::Result<()> {
	let Some(organization_id) = payload.organization_id.filter(|o| !o.is_empty()) else {
		tracing::warn!(event = %payload.event, "webhook.triggered missing organizationId; skipped");
		return Ok(());
	};
	tracing::info!(event = %payload.event, organization_id = %organization_id, "received webhook.triggered (manual/test)");
	dispatch(
		deps,
		DispatchInput {
			event_type: payload.event,
			data: payload.payload.unwrap_or_default(),
			organization_id,
			source: "manual",
			idempotency_key: None,
			user_id: payload.user_id,
		},
	)
	.await;
	Ok(())
}

/// `domain.create|update|delete|undelete|verify`. Only `update` is not
/// idempotent (a domain can be updated many times).
pub async fn on_domain_event(
	deps: &Deps,
	event_type: &'static str,
	payload: DomainEvent,
) -> anyhow::Result<()> {
	let Some((id, name, status)) = domain_data_for_event(deps, event_type, &payload).await? else {
		return Ok(());
	};
	// Verification always lands the domain in active when the event fires.
	let status = if event_type == "domain.verify" {
		Some(status.unwrap_or_else(|| "active".into()))
	} else {
		status
	};
	let key = (event_type != "domain.update").then(|| {
		format!(
			"{}:{event_type}:{}",
			payload.organization_id, payload.domain_id
		)
	});
	dispatch(
		deps,
		input(
			event_type,
			events::domain_data(&id, &name, status.as_deref()),
			&payload.organization_id,
			"domain",
			key,
		),
	)
	.await;
	Ok(())
}

/// What an API key event dispatches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApiKeyWebhook {
	pub event_type: &'static str,
	pub status: Option<&'static str>,
	pub action: Option<&'static str>,
	pub idempotent: bool,
	pub is_delete: bool,
}

/// API key events: `(webhook type, status, action, idempotent, is_delete)`.
pub fn api_key_webhook(subject: &str) -> Option<ApiKeyWebhook> {
	let (event_type, status, action, idempotent, is_delete) = match subject {
		bus_events::API_KEY_CREATED => ("api-key.create", None, None, true, false),
		bus_events::API_KEY_UPDATED => ("api-key.update", None, None, false, false),
		bus_events::API_KEY_DELETED => ("api-key.delete", None, None, true, true),
		bus_events::API_KEY_DISABLED => (
			"api-key.revoke",
			Some("disabled"),
			Some("revoked"),
			true,
			false,
		),
		bus_events::API_KEY_ENABLED => (
			"api-key.update",
			Some("enabled"),
			Some("enabled"),
			false,
			false,
		),
		bus_events::API_KEY_ROTATED => ("api-key.update", None, Some("rotated"), false, false),
		_ => return None,
	};
	Some(ApiKeyWebhook {
		event_type,
		status,
		action,
		idempotent,
		is_delete,
	})
}

pub async fn on_api_key_event(
	deps: &Deps,
	subject: &'static str,
	payload: ApiKeyEvent,
) -> anyhow::Result<()> {
	let Some(ApiKeyWebhook {
		event_type,
		status,
		action,
		idempotent,
		is_delete,
	}) = api_key_webhook(subject)
	else {
		return Ok(());
	};
	if !owned_by_org(
		deps,
		OwnedTable::ApiKey,
		&payload.api_key_id,
		&payload.organization_id,
		is_delete,
	)
	.await?
	{
		return Ok(());
	}
	let key = idempotent.then(|| {
		format!(
			"{}:{event_type}:{}",
			payload.organization_id, payload.api_key_id
		)
	});
	dispatch(
		deps,
		input(
			event_type,
			events::api_key_data(&payload.api_key_id, status, action),
			&payload.organization_id,
			"api-key",
			key,
		),
	)
	.await;
	Ok(())
}

/// `dispatchContactLifecycle`.
pub async fn on_contact_lifecycle(
	deps: &Deps,
	event_type: &'static str,
	idempotent: bool,
	payload: ContactLifecycle,
) -> anyhow::Result<()> {
	if !owned_by_org(
		deps,
		OwnedTable::Contact,
		&payload.contact_id,
		&payload.organization_id,
		event_type == "contact.delete",
	)
	.await?
	{
		return Ok(());
	}
	let data = events::contact_data(ContactData {
		id: &payload.contact_id,
		email: &payload.email,
		first_name: payload.first_name.as_deref(),
		last_name: payload.last_name.as_deref(),
		status: &payload.status,
		source: None,
		deliverability: None,
	});
	let key = idempotent.then(|| {
		format!(
			"{}:{event_type}:{}",
			payload.organization_id, payload.contact_id
		)
	});
	dispatch(
		deps,
		input(event_type, data, &payload.organization_id, "contact", key),
	)
	.await;
	Ok(())
}

pub async fn on_contact_auto_created(
	deps: &Deps,
	payload: ContactAutoCreated,
) -> anyhow::Result<()> {
	if !payload.created
		|| !owned_by_org(
			deps,
			OwnedTable::Contact,
			&payload.contact_id,
			&payload.organization_id,
			false,
		)
		.await?
	{
		return Ok(());
	}
	let data = events::contact_data(ContactData {
		id: &payload.contact_id,
		email: &payload.email,
		first_name: None,
		last_name: None,
		status: "subscribed",
		source: Some("auto"),
		deliverability: None,
	});
	let key = format!(
		"{}:contact.create:{}",
		payload.organization_id, payload.contact_id
	);
	dispatch(
		deps,
		input(
			"contact.create",
			data,
			&payload.organization_id,
			"contact",
			Some(key),
		),
	)
	.await;
	Ok(())
}

pub async fn on_contact_deliverability(
	deps: &Deps,
	payload: ContactDeliverabilityUpdated,
) -> anyhow::Result<()> {
	if !payload.suppressed
		|| !owned_by_org(
			deps,
			OwnedTable::Contact,
			&payload.contact_id,
			&payload.organization_id,
			false,
		)
		.await?
	{
		return Ok(());
	}
	let data = events::contact_data(ContactData {
		id: &payload.contact_id,
		email: &payload.email,
		first_name: None,
		last_name: None,
		status: "blocked",
		source: None,
		deliverability: Some(&payload.deliverability),
	});
	let key = format!(
		"{}:contact.blocked:{}:{}",
		payload.organization_id, payload.contact_id, payload.email_log_id
	);
	dispatch(
		deps,
		input(
			"contact.blocked",
			data,
			&payload.organization_id,
			"contact",
			Some(key),
		),
	)
	.await;
	Ok(())
}

pub async fn on_contact_group(
	deps: &Deps,
	event_type: &'static str,
	idempotent: bool,
	payload: ContactGroupLifecycle,
) -> anyhow::Result<()> {
	if !owned_by_org(
		deps,
		OwnedTable::Group,
		&payload.group_id,
		&payload.organization_id,
		event_type == "contact.group.delete",
	)
	.await?
	{
		return Ok(());
	}
	let key = idempotent.then(|| {
		format!(
			"{}:{event_type}:{}",
			payload.organization_id, payload.group_id
		)
	});
	dispatch(
		deps,
		input(
			event_type,
			events::contact_group_data(&payload.group_id, &payload.name),
			&payload.organization_id,
			"contact",
			key,
		),
	)
	.await;
	Ok(())
}

/// `email.sent|scheduled|opened|clicked|failed`.
pub async fn on_email_event(
	deps: &Deps,
	event_type: &'static str,
	payload: EmailEvent,
) -> anyhow::Result<()> {
	let Some(email) = email_for_event(
		deps,
		event_type,
		&payload.email_log_id,
		&payload.organization_id,
	)
	.await?
	else {
		return Ok(());
	};
	let org = &payload.organization_id;
	let (data, source, key) = match event_type {
		"email.sent" => (
			email_data(&email, Some("sent"), None, None),
			"email",
			format!("{org}:email.sent:{}", email.id),
		),
		"email.scheduled" => {
			let mut data = email_data(&email, Some("scheduled"), None, None);
			// scheduled_at is part of the public contract for this event only.
			data.insert(
				"scheduled_at".into(),
				payload.scheduled_at.clone().unwrap_or(Value::Null),
			);
			(data, "email", format!("{org}:email.scheduled:{}", email.id))
		}
		"email.opened" | "email.clicked" => {
			let Some(event_id) = payload.email_event_id.as_deref() else {
				tracing::warn!(
					event = event_type,
					"email event without emailEventId; dropped"
				);
				return Ok(());
			};
			let url = payload
				.url
				.as_deref()
				.filter(|_| event_type == "email.clicked");
			(
				email_data(&email, None, None, url),
				"tracking",
				format!("{org}:{event_type}:{event_id}"),
			)
		}
		"email.failed" => (
			email_data(
				&email,
				Some("failed"),
				Some(EmailError {
					code: None,
					message: payload.error_message.clone().unwrap_or_default(),
				}),
				None,
			),
			"email",
			format!("{org}:email.failed:{}", email.id),
		),
		_ => return Ok(()),
	};
	dispatch(deps, input(event_type, data, org, source, Some(key))).await;
	Ok(())
}

/// `inbox.inbound_received` → `email.received`. The TS trusted the
/// payload's organization; here the mailbox must belong to it.
pub async fn on_inbound_email(deps: &Deps, payload: InboundEmailReceived) -> anyhow::Result<()> {
	if !owned_by_org(
		deps,
		OwnedTable::Mailbox,
		&payload.mailbox_id,
		&payload.organization_id,
		false,
	)
	.await?
	{
		return Ok(());
	}
	let key = format!(
		"{}:email.received:{}",
		payload.organization_id, payload.inbound_email_id
	);
	dispatch(
		deps,
		input(
			"email.received",
			events::inbound_email_data(&payload),
			&payload.organization_id,
			"inbox",
			Some(key),
		),
	)
	.await;
	Ok(())
}

/// `kumomta.event` → `email.delivered|bounced|delivery_delayed|complained|failed`.
/// The organization comes from the `email_log` row; a record whose
/// `X-Org-ID` / `X-Domain-ID` contradict that row is dropped.
pub async fn on_kumo_event(deps: &Deps, record: KumoRecord) -> anyhow::Result<()> {
	let Some(kind) = record.kind() else {
		return Ok(());
	};
	let Some(webhook_type) = events::webhook_type_for_kumo(kind) else {
		return Ok(());
	};
	let Some(email_log_id) = resolve_email_log_id(&deps.db, &record).await? else {
		return Ok(());
	};
	let Some(email) = store::email_row(&deps.db, &email_log_id).await? else {
		return Ok(());
	};
	if !record.claims_match(&email.organization_id, &email.domain_id) {
		log_org_mismatch(webhook_type, &email_log_id, "kumo headers");
		return Ok(());
	}
	tracing::info!(kind, webhook_type, email_log_id = %email_log_id, organization_id = %email.organization_id, "KumoMTA event → webhook");

	let error = (webhook_type != "email.delivered").then(|| EmailError {
		code: record.response("code").cloned(),
		message: record
			.response_content()
			.or_else(|| {
				record
					.get("bounce_classification")
					.and_then(Value::as_str)
					.filter(|s| !s.is_empty())
			})
			.unwrap_or(if webhook_type == "email.failed" {
				"Message expired"
			} else {
				"Delivery failed"
			})
			.to_string(),
	});
	let data = email_data(
		&email,
		events::status_for_email_webhook_type(webhook_type),
		error,
		None,
	);
	let key = format!(
		"{}:{webhook_type}:{}:{kind}:{}",
		email.organization_id,
		email.id,
		record.id().unwrap_or_default()
	);
	dispatch(
		deps,
		input(
			webhook_type,
			data,
			&email.organization_id,
			"kumomta",
			Some(key),
		),
	)
	.await;
	Ok(())
}

// ── Wiring ───────────────────────────────────────────────────────────────

fn sub<T, F, Fut>(handles: &mut Vec<JoinHandle<()>>, deps: &Deps, subject: &'static str, handler: F)
where
	T: DeserializeOwned + Send + 'static,
	F: Fn(Deps, T) -> Fut + Send + Sync + 'static,
	Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
	let owned = deps.clone();
	handles.push(deps.bus.subscribe(
		subject,
		Some(WEBHOOK_DISPATCHER_QUEUE_GROUP),
		move |payload: T| handler(owned.clone(), payload),
	));
}

/// `initWebhookSubscribers`.
pub fn spawn(deps: &Deps) -> Vec<JoinHandle<()>> {
	let mut handles = Vec::new();
	let h = &mut handles;
	sub(h, deps, bus_events::WEBHOOK_TRIGGERED, |d, p| async move {
		on_webhook_triggered(&d, p).await
	});

	for (subject, event_type) in [
		(subjects::DOMAIN_CREATED, "domain.create"),
		(subjects::DOMAIN_UPDATED, "domain.update"),
		(subjects::DOMAIN_DELETED, "domain.delete"),
		(subjects::DOMAIN_UNDELETED, "domain.undelete"),
		(subjects::DOMAIN_VERIFIED, "domain.verify"),
	] {
		sub(h, deps, subject, move |d, p| async move {
			on_domain_event(&d, event_type, p).await
		});
	}

	for subject in [
		bus_events::API_KEY_CREATED,
		bus_events::API_KEY_UPDATED,
		bus_events::API_KEY_DELETED,
		bus_events::API_KEY_DISABLED,
		bus_events::API_KEY_ENABLED,
		bus_events::API_KEY_ROTATED,
	] {
		sub(h, deps, subject, move |d, p| async move {
			on_api_key_event(&d, subject, p).await
		});
	}

	// Status transitions can repeat (re-subscribe, re-block): not idempotent.
	for (subject, event_type, idempotent) in [
		(bus_events::CONTACT_CREATED, "contact.create", true),
		(bus_events::CONTACT_UPDATED, "contact.update", false),
		(bus_events::CONTACT_DELETED, "contact.delete", true),
		(bus_events::CONTACT_SUBSCRIBED, "contact.subscribed", false),
		(
			bus_events::CONTACT_UNSUBSCRIBED,
			"contact.unsubscribed",
			false,
		),
		(bus_events::CONTACT_BLOCKED, "contact.blocked", false),
	] {
		sub(h, deps, subject, move |d, p| async move {
			on_contact_lifecycle(&d, event_type, idempotent, p).await
		});
	}
	sub(
		h,
		deps,
		bus_events::CONTACT_AUTO_CREATED,
		|d, p| async move { on_contact_auto_created(&d, p).await },
	);
	sub(
		h,
		deps,
		bus_events::CONTACT_DELIVERABILITY_UPDATED,
		|d, p| async move { on_contact_deliverability(&d, p).await },
	);
	for (subject, event_type, idempotent) in [
		(
			bus_events::CONTACT_GROUP_CREATED,
			"contact.group.create",
			true,
		),
		(
			bus_events::CONTACT_GROUP_UPDATED,
			"contact.group.update",
			false,
		),
		(
			bus_events::CONTACT_GROUP_DELETED,
			"contact.group.delete",
			true,
		),
	] {
		sub(h, deps, subject, move |d, p| async move {
			on_contact_group(&d, event_type, idempotent, p).await
		});
	}

	for (subject, event_type) in [
		(bus_events::EMAIL_SENT, "email.sent"),
		(bus_events::EMAIL_SCHEDULED, "email.scheduled"),
		(bus_events::EMAIL_OPENED, "email.opened"),
		(bus_events::EMAIL_CLICKED, "email.clicked"),
		(bus_events::EMAIL_FAILED, "email.failed"),
	] {
		sub(h, deps, subject, move |d, p| async move {
			on_email_event(&d, event_type, p).await
		});
	}
	sub(
		h,
		deps,
		subjects::INBOUND_EMAIL_RECEIVED,
		|d, p| async move { on_inbound_email(&d, p).await },
	);
	sub(h, deps, bus_events::KUMOMTA_EVENT, |d, p| async move {
		on_kumo_event(&d, p).await
	});
	handles
}
