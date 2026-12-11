//! Canonical `envelope.data` objects, a port of
//! `packages/webhook-events/src/payloads.ts`. Customers parse these, so
//! field names, presence rules and key order match the TS builders exactly
//! (`serde_json` is built with `preserve_order`).

use serde_json::{Map, Value, json};

fn object(value: Value) -> Map<String, Value> {
	match value {
		Value::Object(map) => map,
		_ => Map::new(),
	}
}

/// `error` of an email event: `{code?, message}`. `code` is whatever Kumo
/// sent (`response.code`); absent means the key is left out, like
/// `JSON.stringify` drops `undefined`.
#[derive(Debug, Clone, PartialEq)]
pub struct EmailError {
	pub code: Option<Value>,
	pub message: String,
}

/// `buildEmailWebhookData`.
pub struct EmailData<'a> {
	pub email_id: &'a str,
	pub from: &'a str,
	pub to: &'a Value,
	pub subject: Option<&'a str>,
	pub status: &'a str,
	pub error: Option<EmailError>,
	pub url: Option<&'a str>,
}

pub fn email_data(input: EmailData<'_>) -> Map<String, Value> {
	let mut data = object(json!({
		"email_id": input.email_id,
		"from": input.from,
		"to": input.to,
		"subject": input.subject,
		"status": input.status,
	}));
	if let Some(error) = input.error {
		let mut map = Map::new();
		if let Some(code) = error.code {
			map.insert("code".into(), code);
		}
		map.insert("message".into(), Value::String(error.message));
		data.insert("error".into(), Value::Object(map));
	}
	if let Some(url) = input.url {
		data.insert("url".into(), Value::String(url.into()));
	}
	data
}

/// `buildInboundEmailWebhookData` (`email.received`).
pub fn inbound_email_data(payload: &InboundEmailReceived) -> Map<String, Value> {
	object(json!({
		"email_id": payload.inbound_email_id,
		"mailbox_id": payload.mailbox_id,
		"from": payload.from_email,
		"from_name": payload.from_name,
		"to": payload.to_emails,
		"cc": payload.cc_emails.clone().unwrap_or_default(),
		"subject": payload.subject,
		"thread_id": payload.thread_id,
		"has_attachments": payload.has_attachments.unwrap_or(false),
		"is_spam": payload.is_spam.unwrap_or(false),
		"status": "received",
		"message_id": payload.message_id,
	}))
}

/// `buildDomainWebhookData`. The TS callers always pass `status` (the
/// row's, possibly null), so it is always present.
pub fn domain_data(id: &str, name: &str, status: Option<&str>) -> Map<String, Value> {
	object(json!({ "id": id, "name": name, "status": status }))
}

/// `buildContactWebhookData`.
pub struct ContactData<'a> {
	pub id: &'a str,
	pub email: &'a str,
	pub first_name: Option<&'a str>,
	pub last_name: Option<&'a str>,
	pub status: &'a str,
	pub source: Option<&'a str>,
	pub deliverability: Option<&'a str>,
}

pub fn contact_data(input: ContactData<'_>) -> Map<String, Value> {
	let mut data = object(json!({
		"id": input.id,
		"email": input.email,
		"first_name": input.first_name,
		"last_name": input.last_name,
		"status": input.status,
	}));
	if let Some(source) = input.source {
		data.insert("source".into(), Value::String(source.into()));
	}
	if let Some(deliverability) = input.deliverability {
		data.insert(
			"deliverability".into(),
			Value::String(deliverability.into()),
		);
	}
	data
}

/// `buildContactGroupWebhookData`.
pub fn contact_group_data(id: &str, name: &str) -> Map<String, Value> {
	object(json!({ "id": id, "name": name }))
}

/// `buildApiKeyWebhookData`.
pub fn api_key_data(
	api_key_id: &str,
	status: Option<&str>,
	action: Option<&str>,
) -> Map<String, Value> {
	let mut data = object(json!({ "api_key_id": api_key_id }));
	if let Some(status) = status {
		data.insert("status".into(), Value::String(status.into()));
	}
	if let Some(action) = action {
		data.insert("action".into(), Value::String(action.into()));
	}
	data
}

/// `statusForEmailWebhookType`.
pub fn status_for_email_webhook_type(event_type: &str) -> Option<&'static str> {
	Some(match event_type {
		"email.sent" => "sent",
		"email.delivered" => "delivered",
		"email.bounced" => "bounced",
		"email.complained" => "spam",
		"email.failed" => "failed",
		"email.delivery_delayed" => "sent",
		"email.received" => "received",
		"email.scheduled" => "scheduled",
		_ => return None,
	})
}

/// The webhook event a Kumo record type maps to, if any.
pub fn webhook_type_for_kumo(kind: &str) -> Option<&'static str> {
	Some(match kind {
		"Delivery" => "email.delivered",
		"Bounce" | "AdminBounce" | "OOB" => "email.bounced",
		"TransientFailure" => "email.delivery_delayed",
		"Feedback" => "email.complained",
		"Expiration" => "email.failed",
		_ => return None,
	})
}

/// `inbox.inbound_received` (`InboundEmailReceivedPayload`).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboundEmailReceived {
	pub inbound_email_id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	#[serde(default)]
	pub message_id: Option<String>,
	pub from_email: String,
	#[serde(default)]
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	#[serde(default)]
	pub cc_emails: Option<Vec<String>>,
	pub subject: String,
	#[serde(default)]
	pub thread_id: Option<String>,
	#[serde(default)]
	pub has_attachments: Option<bool>,
	#[serde(default)]
	pub is_spam: Option<bool>,
}

#[cfg(test)]
mod tests {
	use super::*;

	fn text(map: Map<String, Value>) -> String {
		serde_json::to_string(&Value::Object(map)).unwrap()
	}

	#[test]
	fn email_data_matches_the_ts_builder() {
		let to = json!(["c@d.com"]);
		let base = || EmailData {
			email_id: "em_1",
			from: "a@b.com",
			to: &to,
			subject: Some("Hi"),
			status: "delivered",
			error: None,
			url: None,
		};
		assert_eq!(
			text(email_data(base())),
			r#"{"email_id":"em_1","from":"a@b.com","to":["c@d.com"],"subject":"Hi","status":"delivered"}"#
		);
		assert_eq!(
			text(email_data(EmailData {
				error: Some(EmailError {
					code: Some(json!(550)),
					message: "no".into()
				}),
				url: Some("https://x"),
				..base()
			})),
			r#"{"email_id":"em_1","from":"a@b.com","to":["c@d.com"],"subject":"Hi","status":"delivered","error":{"code":550,"message":"no"},"url":"https://x"}"#
		);
		assert_eq!(
			text(email_data(EmailData {
				error: Some(EmailError {
					code: None,
					message: "boom".into()
				}),
				..base()
			})),
			r#"{"email_id":"em_1","from":"a@b.com","to":["c@d.com"],"subject":"Hi","status":"delivered","error":{"message":"boom"}}"#
		);
	}

	#[test]
	fn other_builders_match_the_ts_builders() {
		assert_eq!(
			text(domain_data("dom_1", "example.com", Some("active"))),
			r#"{"id":"dom_1","name":"example.com","status":"active"}"#
		);
		assert_eq!(
			text(contact_data(ContactData {
				id: "con_1",
				email: "a@b.com",
				first_name: None,
				last_name: Some("L"),
				status: "blocked",
				source: Some("auto"),
				deliverability: Some("bounced"),
			})),
			r#"{"id":"con_1","email":"a@b.com","first_name":null,"last_name":"L","status":"blocked","source":"auto","deliverability":"bounced"}"#
		);
		assert_eq!(
			text(api_key_data("key_1", Some("disabled"), Some("revoked"))),
			r#"{"api_key_id":"key_1","status":"disabled","action":"revoked"}"#
		);
		assert_eq!(
			text(api_key_data("key_1", None, None)),
			r#"{"api_key_id":"key_1"}"#
		);
		assert_eq!(
			text(contact_group_data("grp_1", "VIP")),
			r#"{"id":"grp_1","name":"VIP"}"#
		);
		let inbound: InboundEmailReceived = serde_json::from_value(json!({
			"inboundEmailId": "ie_1", "mailboxId": "mb_1", "organizationId": "org_1",
			"fromEmail": "a@b.com", "toEmails": ["c@d.com"], "subject": "S",
		}))
		.unwrap();
		assert_eq!(
			text(inbound_email_data(&inbound)),
			r#"{"email_id":"ie_1","mailbox_id":"mb_1","from":"a@b.com","from_name":null,"to":["c@d.com"],"cc":[],"subject":"S","thread_id":null,"has_attachments":false,"is_spam":false,"status":"received","message_id":null}"#
		);
	}

	#[test]
	fn kumo_and_status_maps() {
		assert_eq!(webhook_type_for_kumo("OOB"), Some("email.bounced"));
		assert_eq!(webhook_type_for_kumo("Reception"), None);
		assert_eq!(
			status_for_email_webhook_type("email.complained"),
			Some("spam")
		);
		assert_eq!(
			status_for_email_webhook_type("email.delivery_delayed"),
			Some("sent")
		);
		assert_eq!(status_for_email_webhook_type("nope"), None);
	}
}
