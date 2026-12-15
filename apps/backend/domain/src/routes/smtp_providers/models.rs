//! Bodies for SMTP providers (group `smtp_providers`): `SmtpProviderModel.*`
//! from `model/smtp-provider.model.ts`.
//!
//! Request bodies deserialize into the structs below, then [`validate`]
//! checks what TypeBox checked on top of the types (lengths in UTF-16 code
//! units, patterns, `format: "email"`, integer ranges). Elysia validates
//! before the route's `resolve` macros run, so handlers call these before
//! the route limit counts the request.
//!
//! Response structs keep the TS schema's key order (Elysia orders keys by
//! the response schema).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::ToSchema;

use crate::extract::{EMAIL_FORMAT, field_error, js_len};

/// `SmtpProviderModel.security`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SmtpSecurity {
	/// `starttls`.
	Starttls,
	/// `none`.
	#[serde(rename = "none")]
	Plain,
}

impl SmtpSecurity {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Starttls => "starttls",
			Self::Plain => "none",
		}
	}

	/// The database value (`smtp_security` enum as text).
	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"starttls" => Some(Self::Starttls),
			"none" => Some(Self::Plain),
			_ => None,
		}
	}
}

/// `t.Optional(x)` refuses an explicit `null`: deserialize the value itself
/// (so `null` fails like TypeBox) and wrap it.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
	D: Deserializer<'de>,
	T: Deserialize<'de>,
{
	T::deserialize(deserializer).map(Some)
}

/// Elysia's `t.Integer`: a JSON number with no fractional part (`587.0`
/// passes, as `Number.isInteger` says), or a string in its `integer` format
/// (`!!value && Number.isInteger(+value)`, so `"587"` and `" 0x24b"`), read
/// as `+value`. Kept as `f64` until [`validate`] checks it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JsNumber(pub f64);

impl<'de> Deserialize<'de> for JsNumber {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		#[derive(Deserialize)]
		#[serde(untagged)]
		enum Raw {
			Number(f64),
			Text(String),
		}
		match Raw::deserialize(deserializer) {
			Ok(Raw::Number(number)) => Ok(Self(number)),
			Ok(Raw::Text(text)) => {
				let number = crate::extract::js_to_number(&text);
				if !text.is_empty() && number.is_finite() && number.fract() == 0.0 {
					Ok(Self(number))
				} else {
					Err(serde::de::Error::custom("Expected integer"))
				}
			}
			Err(_) => Err(serde::de::Error::custom("Expected integer")),
		}
	}
}

/// `SmtpProviderModel.createBody`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct CreateBody {
	/// Domain you send from (the part after @ in From). Created automatically if it isn't in Reloop yet — no DNS setup needed.
	#[schema(min_length = 4, max_length = 255)]
	pub domain: String,
	/// Defaults to the sending domain
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 100)]
	pub name: Option<String>,
	/// SMTP server hostname, e.g. smtp.sendgrid.net
	#[schema(min_length = 1, max_length = 255, pattern = "^[A-Za-z0-9.-]+$")]
	pub host: String,
	#[schema(value_type = i64, minimum = 1, maximum = 65535)]
	pub port: JsNumber,
	#[serde(default, deserialize_with = "present")]
	pub security: Option<SmtpSecurity>,
	#[schema(min_length = 1, max_length = 255)]
	pub username: String,
	#[schema(min_length = 1, max_length = 1024)]
	pub password: String,
}

/// `SmtpProviderModel.updateBody`.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct UpdateBody {
	/// Domain you send from (the part after @ in From). Created automatically if it isn't in Reloop yet — no DNS setup needed.
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 4, max_length = 255)]
	pub domain: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 100)]
	pub name: Option<String>,
	/// SMTP server hostname, e.g. smtp.sendgrid.net
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 255, pattern = "^[A-Za-z0-9.-]+$")]
	pub host: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(value_type = Option<i64>, minimum = 1, maximum = 65535)]
	pub port: Option<JsNumber>,
	#[serde(default, deserialize_with = "present")]
	pub security: Option<SmtpSecurity>,
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 255)]
	pub username: Option<String>,
	/// Omit to keep the stored password
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 1024)]
	pub password: Option<String>,
}

/// `SmtpProviderModel.sendTestBody`: send a real test email through
/// credentials that aren't saved yet.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct SendTestBody {
	/// SMTP server hostname, e.g. smtp.sendgrid.net
	#[schema(min_length = 1, max_length = 255, pattern = "^[A-Za-z0-9.-]+$")]
	pub host: String,
	#[schema(value_type = i64, minimum = 1, maximum = 65535)]
	pub port: JsNumber,
	#[serde(default, deserialize_with = "present")]
	pub security: Option<SmtpSecurity>,
	#[schema(min_length = 1, max_length = 255)]
	pub username: String,
	#[schema(min_length = 1, max_length = 1024)]
	pub password: String,
	/// From address on the sending domain, e.g. hello@example.com
	#[schema(format = Email, max_length = 320)]
	pub from: String,
	/// Where to deliver the test email
	#[schema(format = Email, max_length = 320)]
	pub to: String,
}

/// `SmtpProviderModel.testBody` (the body itself is optional).
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct TestBody {
	/// Also send a real test email to this address
	#[serde(default, deserialize_with = "present")]
	#[schema(format = Email, max_length = 320)]
	pub to: Option<String>,
	#[serde(default, deserialize_with = "present")]
	#[schema(format = Email, max_length = 320)]
	pub from: Option<String>,
}

/// `{ providerId }` for the internal `/smtp-relay`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SmtpRelayBody {
	pub provider_id: String,
}

/// `{ id, domain }` of a domain relayed through a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SmtpProviderDomain {
	pub id: String,
	pub domain: String,
}

/// `SmtpProviderModel.provider`. Never includes the password.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SmtpProvider {
	/// Always `smtp_provider`.
	#[schema(value_type = String, example = "smtp_provider")]
	pub object: &'static str,
	pub id: String,
	pub name: String,
	pub host: String,
	pub port: i32,
	/// starttls = require STARTTLS with a valid certificate (587/25/2525). none = plaintext, self-hosted only. Implicit TLS (465) is not supported.
	pub security: String,
	pub username: Option<String>,
	pub has_password: bool,
	/// Sending domains relayed through this provider
	pub domains: Vec<SmtpProviderDomain>,
	/// `unverified`, `ok` or `failing`.
	pub status: String,
	#[schema(format = DateTime)]
	pub last_tested_at: Option<String>,
	pub last_error: Option<String>,
	#[schema(format = DateTime)]
	pub created_at: String,
	#[schema(format = DateTime)]
	pub updated_at: String,
}

/// `SmtpProviderModel.listResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ListResponse {
	/// Always `list`.
	#[schema(value_type = String, example = "list")]
	pub object: &'static str,
	/// Plan cap on providers (null = unlimited)
	pub limit: Option<i64>,
	pub items: Vec<SmtpProvider>,
}

/// `SmtpProviderModel.testResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TestResponse {
	pub ok: bool,
	pub error: Option<String>,
	pub provider: SmtpProvider,
}

/// `SmtpProviderModel.sendTestResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SendTestResponse {
	pub ok: bool,
	pub error: Option<String>,
}

/// `SmtpProviderModel.deleteResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteResponse {
	/// Always `smtp_provider`.
	#[schema(value_type = String, example = "smtp_provider")]
	pub object: &'static str,
	pub id: String,
	/// Always `true`.
	pub deleted: bool,
}

/// The internal `/smtp-relay` answer.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SmtpRelayResponse {
	pub host: String,
	pub addr: String,
	pub port: i32,
	pub security: String,
	pub username: Option<String>,
	pub password: Option<String>,
}

/// `DomainModel.unauthorized` (the TS list route declared it for 403).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Unauthorized {
	#[schema(value_type = String, example = "Unauthorized access")]
	pub message: &'static str,
}

// ── Validation (what TypeBox checked beyond the types) ─────────────────

/// `DomainModel.domainPattern`.
static DOMAIN_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(\.[a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*\.[a-zA-Z]{2,}$",
	)
	.expect("domain pattern")
});

/// The SMTP `host` pattern.
static HOST_PATTERN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[A-Za-z0-9.-]+$").expect("host pattern"));

/// A string rule: `minLength`, `maxLength` and an optional pattern / format.
struct Rule {
	min: usize,
	max: usize,
	pattern: Option<&'static LazyLock<Regex>>,
	label: &'static str,
}

const DOMAIN: Rule = Rule {
	min: 4,
	max: 255,
	pattern: Some(&DOMAIN_PATTERN),
	label: "pattern",
};
const NAME: Rule = Rule {
	min: 1,
	max: 100,
	pattern: None,
	label: "",
};
const HOST: Rule = Rule {
	min: 1,
	max: 255,
	pattern: Some(&HOST_PATTERN),
	label: "pattern",
};
const USERNAME: Rule = Rule {
	min: 1,
	max: 255,
	pattern: None,
	label: "",
};
const PASSWORD: Rule = Rule {
	min: 1,
	max: 1024,
	pattern: None,
	label: "",
};
const EMAIL: Rule = Rule {
	min: 0,
	max: 320,
	pattern: Some(&EMAIL_FORMAT),
	label: "format 'email'",
};

fn check(errors: &mut Vec<ApiFieldError>, path: &str, value: &str, rule: &Rule) {
	let len = js_len(value);
	if len < rule.min {
		errors.push(field_error(
			path,
			format!("Expected string length greater or equal to {}", rule.min),
		));
	}
	if len > rule.max {
		errors.push(field_error(
			path,
			format!("Expected string length less or equal to {}", rule.max),
		));
	}
	if let Some(pattern) = rule.pattern
		&& !pattern.is_match(value)
	{
		errors.push(field_error(
			path,
			if rule.label == "pattern" {
				format!("Expected string to match '{}'", pattern.as_str())
			} else {
				format!("Expected string to match {}", rule.label)
			},
		));
	}
}

fn check_opt(errors: &mut Vec<ApiFieldError>, path: &str, value: Option<&str>, rule: &Rule) {
	if let Some(value) = value {
		check(errors, path, value, rule);
	}
}

fn check_port(errors: &mut Vec<ApiFieldError>, port: JsNumber) {
	let value = port.0;
	if value.fract() != 0.0 || !value.is_finite() {
		errors.push(field_error("/port", "Expected integer"));
		return;
	}
	if value < 1.0 {
		errors.push(field_error(
			"/port",
			"Expected integer to be greater or equal to 1",
		));
	}
	if value > 65535.0 {
		errors.push(field_error(
			"/port",
			"Expected integer to be less or equal to 65535",
		));
	}
}

fn finish(errors: Vec<ApiFieldError>) -> Result<(), ApiError> {
	if errors.is_empty() {
		Ok(())
	} else {
		Err(ApiError::validation("body", errors))
	}
}

/// The port as an `i32`, after [`validate`] passed.
pub fn port(port: JsNumber) -> i32 {
	port.0 as i32
}

/// TypeBox's checks on top of the types: 422 like the extractor's.
pub trait Validate {
	fn validate(&self) -> Result<(), ApiError>;
}

impl Validate for CreateBody {
	fn validate(&self) -> Result<(), ApiError> {
		let mut errors = Vec::new();
		check(&mut errors, "/domain", &self.domain, &DOMAIN);
		check_opt(&mut errors, "/name", self.name.as_deref(), &NAME);
		check(&mut errors, "/host", &self.host, &HOST);
		check_port(&mut errors, self.port);
		check(&mut errors, "/username", &self.username, &USERNAME);
		check(&mut errors, "/password", &self.password, &PASSWORD);
		finish(errors)
	}
}

impl Validate for UpdateBody {
	fn validate(&self) -> Result<(), ApiError> {
		let mut errors = Vec::new();
		check_opt(&mut errors, "/domain", self.domain.as_deref(), &DOMAIN);
		check_opt(&mut errors, "/name", self.name.as_deref(), &NAME);
		check_opt(&mut errors, "/host", self.host.as_deref(), &HOST);
		if let Some(port) = self.port {
			check_port(&mut errors, port);
		}
		check_opt(
			&mut errors,
			"/username",
			self.username.as_deref(),
			&USERNAME,
		);
		check_opt(
			&mut errors,
			"/password",
			self.password.as_deref(),
			&PASSWORD,
		);
		finish(errors)
	}
}

impl Validate for SendTestBody {
	fn validate(&self) -> Result<(), ApiError> {
		let mut errors = Vec::new();
		check(&mut errors, "/host", &self.host, &HOST);
		check_port(&mut errors, self.port);
		check(&mut errors, "/username", &self.username, &USERNAME);
		check(&mut errors, "/password", &self.password, &PASSWORD);
		check(&mut errors, "/from", &self.from, &EMAIL);
		check(&mut errors, "/to", &self.to, &EMAIL);
		finish(errors)
	}
}

impl Validate for TestBody {
	fn validate(&self) -> Result<(), ApiError> {
		let mut errors = Vec::new();
		check_opt(&mut errors, "/to", self.to.as_deref(), &EMAIL);
		check_opt(&mut errors, "/from", self.from.as_deref(), &EMAIL);
		finish(errors)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_json;

	fn paths(error: ApiError) -> Vec<String> {
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn create_body_rules() {
		let ok: CreateBody = parse_json(
			br#"{"domain":"example.com","host":"smtp.sendgrid.net","port":587,"username":"apikey","password":"x"}"#,
		)
		.unwrap();
		ok.validate().unwrap();
		assert_eq!(port(ok.port), 587);
		assert_eq!(ok.security, None);

		let bad: CreateBody = parse_json(
			br#"{"domain":"www","host":"smtp host","port":587.5,"username":"","password":"x","name":""}"#,
		)
		.unwrap();
		assert_eq!(
			paths(bad.validate().unwrap_err()),
			["/domain", "/domain", "/name", "/host", "/port", "/username"]
		);

		let float_int: CreateBody = parse_json(
			br#"{"domain":"example.com","host":"h","port":587.0,"username":"u","password":"p"}"#,
		)
		.unwrap();
		float_int.validate().unwrap();

		let out_of_range: CreateBody = parse_json(
			br#"{"domain":"example.com","host":"h","port":70000,"username":"u","password":"p"}"#,
		)
		.unwrap();
		assert_eq!(paths(out_of_range.validate().unwrap_err()), ["/port"]);

		// `t.Optional` refuses null, `security` must be a known literal.
		assert_eq!(
			parse_json::<CreateBody>(
				br#"{"domain":"example.com","host":"h","port":1,"username":"u","password":"p","name":null}"#
			)
			.unwrap_err()
			.status,
			422
		);
		let plain: CreateBody = parse_json(
			br#"{"domain":"example.com","host":"h","port":1,"username":"u","password":"p","security":"none"}"#,
		)
		.unwrap();
		assert_eq!(plain.security, Some(SmtpSecurity::Plain));
		assert_eq!(
			parse_json::<CreateBody>(
				br#"{"domain":"example.com","host":"h","port":1,"username":"u","password":"p","security":"tls"}"#
			)
			.unwrap_err()
			.status,
			422
		);
	}

	#[test]
	fn email_format_matches_elysia() {
		assert!(crate::extract::is_email_format("hello@example.com"));
		assert!(crate::extract::is_email_format("A.B+tag@Sub.Example.CO"));
		assert!(!crate::extract::is_email_format("hello@localhost"));
		assert!(!crate::extract::is_email_format("hello@@example.com"));
		assert!(!crate::extract::is_email_format("Name <hello@example.com>"));
		assert!(!crate::extract::is_email_format(".a@example.com"));
		let body: TestBody = parse_json(br#"{"to":"not-an-email"}"#).unwrap();
		assert_eq!(paths(body.validate().unwrap_err()), ["/to"]);
		let empty: TestBody = parse_json(b"{}").unwrap();
		empty.validate().unwrap();
	}

	#[test]
	fn ports_accept_integer_strings_like_elysia() {
		let port = |json: &str| {
			parse_json::<CreateBody>(
				format!(r#"{{"domain":"send.example.com","host":"smtp.example.com","port":{json},"username":"u","password":"p"}}"#)
					.as_bytes(),
			)
			.map(|body| body.port.0)
		};
		assert_eq!(port("587").unwrap(), 587.0);
		assert_eq!(port(r#""587""#).unwrap(), 587.0);
		assert_eq!(port(r#"" 0x24b""#).unwrap(), 587.0);
		for bad in [r#""""#, r#""25.5""#, r#""abc""#, "true", "null"] {
			assert_eq!(port(bad).unwrap_err().status, 422, "{bad}");
		}
	}

	#[test]
	fn update_body_is_all_optional() {
		let empty: UpdateBody = parse_json(b"{}").unwrap();
		empty.validate().unwrap();
		let bad: UpdateBody = parse_json(br#"{"password":"","domain":"x.c"}"#).unwrap();
		assert_eq!(
			paths(bad.validate().unwrap_err()),
			["/domain", "/domain", "/password"]
		);
	}
}
