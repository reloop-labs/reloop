//! Bodies for the MTA endpoints (group `mta`). Field names and order are
//! the TS route schemas' (Elysia orders response keys by the schema).

use serde::{Deserialize, Serialize};

use crate::routes::sending_ips::egress::Egress;

/// `POST /v1/verify` body: `t.Object({ domain: t.String() })`.
#[derive(Debug, Deserialize)]
pub struct VerifyBody {
	pub domain: String,
}

/// `POST /v1/verify` 200.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyResponse {
	pub user_id: String,
	pub organization_id: String,
	pub is_verified: bool,
}

/// `POST /v1/smtp-auth` body: `t.Optional(t.Object({ email:
/// t.Optional(t.String({ maxLength: 320 })) }))`.
#[derive(Debug, Default, Deserialize)]
pub struct SmtpAuthBody {
	#[serde(default)]
	pub email: Option<String>,
}

/// `POST /v1/smtp-auth` 200: `{ ok: true, organizationId }`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpAuthResponse {
	pub ok: bool,
	pub organization_id: String,
}

/// `POST /v1/imap-auth` body: `t.Object({ email: t.String({ minLength: 3,
/// maxLength: 320 }) })`.
#[derive(Debug, Deserialize)]
pub struct ImapAuthBody {
	pub email: String,
}

/// `POST /v1/imap-auth` 200: `{ ok: true, mailboxId }`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImapAuthResponse {
	pub ok: bool,
	pub mailbox_id: String,
}

/// `POST /v1/dkim-key` body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DkimKeyBody {
	pub domain_name: String,
	/// Envelope recipients; picks the sending IP and its warmup budget
	/// (`maxItems: 1000`).
	#[serde(default)]
	pub recipients: Option<Vec<String>>,
}

/// `POST /v1/dkim-key` 200.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DkimKeyResponse {
	/// Null only for relay domains without a verified Reloop DKIM record.
	pub selector: Option<String>,
	pub private_key: Option<String>,
	pub smtp_provider_id: Option<String>,
	pub egress: Egress,
}

/// `POST /v1/store-raw` body.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreRawBody {
	pub email_log_id: String,
	pub raw_message: String,
}

/// `POST /v1/store-raw` 200: `{ ok: true }`.
#[derive(Debug, Serialize)]
pub struct OkResponse {
	pub ok: bool,
}

/// `POST /v1/check-recipient` body: `t.Object({ email: t.String({
/// maxLength: 320 }) })`.
#[derive(Debug, Deserialize)]
pub struct CheckRecipientBody {
	pub email: String,
}

/// `POST /v1/check-recipient` 200.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CheckRecipientResponse {
	pub allowed: bool,
}

/// `POST /v1/log-incoming` body (`LogIncomingParams`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogIncomingBody {
	pub domain_name: String,
	pub message_id: String,
	#[serde(default)]
	pub provider_message_id: Option<String>,
	pub from_email: String,
	/// Address in the From header; may differ from the envelope sender on
	/// the same domain.
	#[serde(default)]
	pub header_from_email: Option<String>,
	pub to_emails: Vec<String>,
	pub subject: String,
	#[serde(default)]
	pub text_body: Option<String>,
	#[serde(default)]
	pub html_body: Option<String>,
	#[serde(default)]
	pub raw_message: Option<String>,
	/// `t.Number()`: any JSON number.
	pub size: f64,
	/// Set by the SMTP policy when the message has HTML but no text/plain
	/// part.
	#[serde(default)]
	pub generate_plain_text: Option<bool>,
}

/// `POST /v1/log-incoming` 200.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogIncomingResponse {
	pub id: String,
	pub tracking_domain: Option<String>,
	pub click_tracking: bool,
	pub open_tracking: bool,
	/// `opportunistic` or `enforced`.
	pub tls: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub plain_text: Option<String>,
}
