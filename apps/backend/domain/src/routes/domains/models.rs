//! Request and response bodies for the domain CRUD routes (group
//! `domains`): `DomainModel.*` from `model/domain.model.ts` and
//! `DNSModel.domainNameserversResponse`.
//!
//! Responses are serialized the way Elysia normalizes a handler's value to
//! the route's response schema: keys in schema order, undeclared fields
//! dropped, optional fields left out when the handler did not set them
//! (`None`), nullable fields written as `null`. Which optional fields each
//! route sets mirrors the object its TS controller returned.
//!
//! The audit hook saw the handler's value *before* that normalization; see
//! [`super::raw`].

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiError, billing::iso};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::{
	extract::{field_error, js_len},
	shared::rows::{DnsRecordRow, DomainRow},
};

/// `DomainModel.domainPattern`.
pub static DOMAIN_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*\.[a-zA-Z]{2,}$",
	)
	.expect("domain pattern compiles")
});

/// A field TypeBox declared `t.Optional(T)`: absent is `None`, `null` is
/// rejected (422) like any other value of the wrong type.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
	deserializer: D,
) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

/// A field TypeBox declared `t.Optional(t.Union([T, t.Null()]))`: absent is
/// `None`, `null` is `Some(None)`.
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
	deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
	Option::<T>::deserialize(deserializer).map(Some)
}

/// `t.Union([t.Literal("opportunistic"), t.Literal("enforced")])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TlsMode {
	Opportunistic,
	Enforced,
}

impl TlsMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Opportunistic => "opportunistic",
			Self::Enforced => "enforced",
		}
	}
}

/// The `domain_status` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DomainStatus {
	Pending,
	Verifying,
	Active,
	Suspended,
	Failed,
}

impl DomainStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pending => "pending",
			Self::Verifying => "verifying",
			Self::Active => "active",
			Self::Suspended => "suspended",
			Self::Failed => "failed",
		}
	}
}

/// `DomainModel.createDomainBody`. Elysia filled the defaults in before the
/// handler ran (`click_tracking`, `open_tracking`, `sending_email`,
/// `receiving_email`: `true`; `tls`: `opportunistic`); [`Self::defaults`]
/// does the same.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[schema(example = json!({
	"domain": "send.example.com",
	"click_tracking": true,
	"open_tracking": true,
	"tls": "opportunistic",
	"sending_email": true,
	"receiving_email": true
}))]
pub struct CreateDomainBody {
	/// Domain name (e.g., send.reloop.com)
	#[schema(
		min_length = 4,
		max_length = 255,
		pattern = r"^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*\.[a-zA-Z]{2,}$"
	)]
	pub domain: String,
	/// Whether click tracking is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>, default = true)]
	pub click_tracking: Option<bool>,
	/// Whether open tracking is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>, default = true)]
	pub open_tracking: Option<bool>,
	/// TLS mode for the domain
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<TlsMode>)]
	pub tls: Option<TlsMode>,
	/// Whether sending email is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>, default = true)]
	pub sending_email: Option<bool>,
	/// Whether receiving email is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>, default = true)]
	pub receiving_email: Option<bool>,
}

/// [`CreateDomainBody`] after Elysia's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateDomainInput {
	pub domain: String,
	pub click_tracking: bool,
	pub open_tracking: bool,
	pub tls: TlsMode,
	pub sending_email: bool,
	pub receiving_email: bool,
}

impl CreateDomainBody {
	/// The schema's checks serde cannot express (`minLength`, `maxLength`,
	/// `pattern` on `domain`), then the defaults.
	pub fn validate(self) -> Result<CreateDomainInput, ApiError> {
		// TypeBox reports every failing keyword of the field.
		let len = js_len(&self.domain);
		let mut errors = Vec::new();
		if len < 4 {
			errors.push(field_error(
				"/domain",
				"Expected string length greater or equal to 4",
			));
		}
		if len > 255 {
			errors.push(field_error(
				"/domain",
				"Expected string length less or equal to 255",
			));
		}
		if !DOMAIN_PATTERN.is_match(&self.domain) {
			errors.push(field_error(
				"/domain",
				format!("Expected string to match '{}'", DOMAIN_PATTERN.as_str()),
			));
		}
		if !errors.is_empty() {
			return Err(ApiError::validation("body", errors));
		}
		Ok(CreateDomainInput {
			domain: self.domain,
			click_tracking: self.click_tracking.unwrap_or(true),
			open_tracking: self.open_tracking.unwrap_or(true),
			tls: self.tls.unwrap_or(TlsMode::Opportunistic),
			sending_email: self.sending_email.unwrap_or(true),
			receiving_email: self.receiving_email.unwrap_or(true),
		})
	}
}

impl CreateDomainInput {
	/// The body as the TS handler (and its audit hook) saw it: defaults
	/// applied, unknown keys removed, keys in schema order.
	pub fn audit_body(&self) -> serde_json::Value {
		serde_json::json!({
			"domain": self.domain,
			"click_tracking": self.click_tracking,
			"open_tracking": self.open_tracking,
			"tls": self.tls.as_str(),
			"sending_email": self.sending_email,
			"receiving_email": self.receiving_email,
		})
	}
}

/// `DomainModel.updateDomainBody`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[schema(example = json!({
	"click_tracking": true,
	"open_tracking": true,
	"sending_email": true,
	"receiving_email": false
}))]
pub struct UpdateDomainBody {
	/// Whether click tracking is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>)]
	pub click_tracking: Option<bool>,
	/// Whether open tracking is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>)]
	pub open_tracking: Option<bool>,
	/// Whether sending email is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>)]
	pub sending_email: Option<bool>,
	/// Whether receiving email is enabled
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<bool>)]
	pub receiving_email: Option<bool>,
	/// TLS mode for the domain
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<TlsMode>)]
	pub tls: Option<TlsMode>,
	/// Relay mail for this domain through a bring-your-own SMTP provider. null = send through Reloop.
	#[serde(default, deserialize_with = "nullable")]
	#[schema(value_type = Option<String>, nullable)]
	pub smtp_provider_id: Option<Option<String>>,
}

impl UpdateDomainBody {
	/// The body as the TS handler (and its audit hook) saw it: unknown keys
	/// removed, keys in schema order.
	pub fn audit_body(&self) -> serde_json::Value {
		let mut map = serde_json::Map::new();
		let mut put = |key: &str, value: Option<serde_json::Value>| {
			if let Some(value) = value {
				map.insert(key.into(), value);
			}
		};
		put("click_tracking", self.click_tracking.map(Into::into));
		put("open_tracking", self.open_tracking.map(Into::into));
		put("sending_email", self.sending_email.map(Into::into));
		put("receiving_email", self.receiving_email.map(Into::into));
		put("tls", self.tls.map(|tls| tls.as_str().into()));
		put(
			"smtp_provider_id",
			self.smtp_provider_id.clone().map(|id| id.into()),
		);
		serde_json::Value::Object(map)
	}
}

/// `DomainModel.domainQuery` (with `cursorQuery`).
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DomainQuery {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	pub cursor: Option<String>,
	// Strings, read as Elysia's `t.Numeric` (`list.rs`).
	#[param(minimum = 1, default = 1, value_type = Option<f64>)]
	pub page: Option<String>,
	#[param(minimum = 1, maximum = 100, default = 10, value_type = Option<f64>)]
	pub limit: Option<String>,
	/// Search query for domain name
	pub q: Option<String>,
	#[param(value_type = Option<DomainStatus>)]
	pub status: Option<String>,
}

/// `DomainModel.dnsRecordResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DnsRecordResponse {
	/// Unique DNS record identifier
	pub id: String,
	/// DNS record type
	pub record_type: String,
	/// DNS record type name. OWNERSHIP is a TXT record proving you control the domain; it appears when the domain is already added in another organization, and verifying it moves the domain to yours.
	pub record_type_name: String,
	/// Domain name
	pub domain: String,
	/// DNS record name
	pub name: String,
	/// DNS record value
	pub value: String,
	/// Time to live in seconds or Auto
	pub ttl: String,
	/// Record priority (for MX records)
	pub priority: Option<i32>,
	/// Verification error message
	pub verification_error: Option<String>,
	/// Purpose of the record
	pub purpose: String,
	#[schema(format = DateTime)]
	pub created_at: String,
	/// Domain verification status
	pub status: String,
	#[schema(format = DateTime)]
	pub updated_at: String,
}

impl From<&DnsRecordRow> for DnsRecordResponse {
	fn from(row: &DnsRecordRow) -> Self {
		Self {
			id: row.id.clone(),
			record_type: row.record_type.clone(),
			record_type_name: row.record_type_name.clone(),
			domain: row.domain.clone(),
			name: row.name.clone(),
			value: row.value.clone(),
			ttl: row.ttl.clone(),
			priority: row.priority,
			verification_error: row.verification_error.clone(),
			purpose: row.purpose.clone(),
			created_at: iso(row.created_at),
			status: row.status.clone(),
			updated_at: iso(row.updated_at),
		}
	}
}

/// `DomainModel.domainResponse` (`domainBaseResponse` plus `event`). The
/// list's items are the same without `event`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainResponse {
	#[schema(value_type = String, default = "domain")]
	pub object: &'static str,
	/// Unique domain identifier
	pub id: String,
	/// Domain name (e.g., send.reloop.com)
	pub domain: String,
	/// Domain verification status
	#[schema(value_type = DomainStatus)]
	pub status: String,
	/// Whether user has verified the domain
	pub user_verified_domain: bool,
	/// Whether system has verified the domain
	pub system_verified: bool,
	/// Custom return path subdomain for SPF and bounce handling
	#[schema(default = "inbound")]
	pub custom_return_path: String,
	/// Custom tracking subdomain for click/open tracking
	#[schema(default = "tracking")]
	pub tracking_subdomain: String,
	/// Whether click tracking is enabled for the domain
	pub is_click_tracking_enabled: bool,
	/// Whether open tracking is enabled for the domain
	pub is_open_tracking_enabled: bool,
	/// TLS mode for the domain
	#[schema(value_type = TlsMode)]
	pub tls: String,
	/// Whether domain is used for tracking
	pub is_tracking_domain: bool,
	/// Bring-your-own SMTP relay used for this domain (null = Reloop delivery)
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>, nullable)]
	pub smtp_provider_id: Option<Option<String>>,
	/// Whether sending email is enabled for the domain
	pub is_sending_email_enabled: bool,
	/// Whether receiving email is enabled for the domain
	pub is_receiving_email_enabled: bool,
	/// Reason for verification failure
	pub verification_failed_reason: Option<String>,
	/// When Reloop blocked sending from this domain (null = not blocked)
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>, format = DateTime, nullable)]
	pub sending_blocked_at: Option<Option<String>>,
	/// Why Reloop blocked sending from this domain
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>, nullable)]
	pub sending_blocked_message: Option<Option<String>>,
	/// Number of emails sent using this domain
	#[serde(skip_serializing_if = "Option::is_none")]
	pub sent_count: Option<i64>,
	/// Number of emails received by this domain's mailboxes
	#[serde(skip_serializing_if = "Option::is_none")]
	pub received_count: Option<i64>,
	/// Registrar creation date from RDAP
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>, format = DateTime, nullable)]
	pub registrar_created_at: Option<Option<String>>,
	/// Domain age in days from registrar
	#[serde(skip_serializing_if = "Option::is_none")]
	pub age_days: Option<i64>,
	/// Effective daily cap (override wins over age band)
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<i64>, nullable)]
	pub daily_cap: Option<Option<i64>>,
	/// Admin override for the daily cap (null = automatic)
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<i64>, nullable)]
	pub daily_cap_override: Option<Option<i64>>,
	/// Emails sent today for this domain
	#[serde(skip_serializing_if = "Option::is_none")]
	pub sent_today: Option<i64>,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<i64>, nullable)]
	pub remaining: Option<Option<i64>>,
	/// Age source: rdap or reloop
	#[serde(skip_serializing_if = "Option::is_none")]
	pub source: Option<String>,
	/// DNS records for the domain
	pub dns_records: Vec<DnsRecordResponse>,
	/// Last verification timestamp
	#[schema(format = DateTime)]
	pub last_verified_at: Option<String>,
	#[schema(format = DateTime)]
	pub created_at: String,
	#[schema(format = DateTime)]
	pub updated_at: String,
	/// Event ID for the mutation
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event: Option<String>,
}

impl DomainResponse {
	/// The required fields from the row and its records; every optional
	/// field unset.
	pub fn base(row: &DomainRow, records: &[DnsRecordRow]) -> Self {
		Self {
			object: "domain",
			id: row.id.clone(),
			domain: row.domain.clone(),
			status: row.status.clone(),
			user_verified_domain: row.user_verified_domain,
			system_verified: row.system_verified,
			custom_return_path: row.custom_return_path.clone(),
			tracking_subdomain: row.tracking_subdomain.clone(),
			is_click_tracking_enabled: row.is_click_tracking_enabled,
			is_open_tracking_enabled: row.is_open_tracking_enabled,
			tls: row.tls.clone(),
			is_tracking_domain: row.is_tracking_domain,
			smtp_provider_id: None,
			is_sending_email_enabled: row.is_sending_email_enabled,
			is_receiving_email_enabled: row.is_receiving_email_enabled,
			verification_failed_reason: row.verification_failed_reason.clone(),
			sending_blocked_at: None,
			sending_blocked_message: None,
			sent_count: None,
			received_count: None,
			registrar_created_at: None,
			age_days: None,
			daily_cap: None,
			daily_cap_override: None,
			sent_today: None,
			remaining: None,
			source: None,
			dns_records: records.iter().map(DnsRecordResponse::from).collect(),
			last_verified_at: row.last_verified_at.map(iso),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
			event: None,
		}
	}

	/// Sets the optional fields a spread of the whole row (`...row`)
	/// carries: `smtpProviderId`, `sendingBlockedAt`,
	/// `sendingBlockedMessage`, `dailyCapOverride`.
	pub fn with_row_extras(mut self, row: &DomainRow) -> Self {
		self.smtp_provider_id = Some(row.smtp_provider_id.clone());
		self.sending_blocked_at = Some(row.sending_blocked_at.map(iso));
		self.sending_blocked_message = Some(row.sending_blocked_message.clone());
		self.daily_cap_override = Some(row.daily_cap_override.map(i64::from));
		self
	}
}

/// `DomainModel.domainListResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainListResponse {
	#[schema(value_type = String, default = "domain")]
	pub object: &'static str,
	pub domains: Vec<DomainResponse>,
	pub total: i64,
	#[schema(value_type = f64)]
	pub page: serde_json::Number,
	#[schema(value_type = f64)]
	pub limit: serde_json::Number,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	pub next_cursor: Option<String>,
	/// Event ID for the list request
	pub event: String,
}

/// `DNSModel.domainNameserversResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainNameserversResponse {
	#[schema(value_type = String, default = "domain_nameservers")]
	pub object: &'static str,
	pub domain_id: String,
	pub domain: String,
	pub nameservers: Option<Vec<String>>,
	pub dns_provider: Option<String>,
	/// Event ID for the query
	pub event: String,
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_json;

	#[test]
	fn create_body_validation_and_defaults() {
		let body: CreateDomainBody = parse_json(br#"{"domain":"send.example.com","x":1}"#).unwrap();
		let input = body.validate().unwrap();
		assert_eq!(
			input.audit_body().to_string(),
			r#"{"domain":"send.example.com","click_tracking":true,"open_tracking":true,"tls":"opportunistic","sending_email":true,"receiving_email":true}"#
		);
		for bad in [
			"a.b",
			"example",
			"-a.example.com",
			"exa mple.com",
			"example.c0m",
		] {
			let body: CreateDomainBody =
				parse_json(format!(r#"{{"domain":"{bad}"}}"#).as_bytes()).unwrap();
			assert_eq!(body.validate().unwrap_err().status, 422, "{bad}");
		}
		let long = format!("{}.com", "a.".repeat(130));
		let body: CreateDomainBody =
			parse_json(format!(r#"{{"domain":"{long}"}}"#).as_bytes()).unwrap();
		assert_eq!(body.validate().unwrap_err().status, 422);
		assert_eq!(
			parse_json::<CreateDomainBody>(br#"{"domain":"a.com","tls":"none"}"#)
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			parse_json::<CreateDomainBody>(br#"{"domain":"a.com","click_tracking":null}"#)
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			parse_json::<CreateDomainBody>(br#"{}"#).unwrap_err().status,
			422
		);
	}

	#[test]
	fn update_body_distinguishes_null_and_absent() {
		let body: UpdateDomainBody = parse_json(br#"{"smtp_provider_id":null}"#).unwrap();
		assert_eq!(body.smtp_provider_id, Some(None));
		assert_eq!(
			body.audit_body().to_string(),
			r#"{"smtp_provider_id":null}"#
		);
		let body: UpdateDomainBody =
			parse_json(br#"{"tls":"enforced","click_tracking":false}"#).unwrap();
		assert_eq!(body.smtp_provider_id, None);
		assert_eq!(
			body.audit_body().to_string(),
			r#"{"click_tracking":false,"tls":"enforced"}"#
		);
		assert_eq!(
			parse_json::<UpdateDomainBody>(br#"{"sending_email":null}"#)
				.unwrap_err()
				.status,
			422
		);
	}
}
