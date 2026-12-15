//! The TypeBox schema of `MailModel.sendEmailBody` / `sendBatchBody`
//! (`model/mail.model.ts`) as checks, returning 422s through
//! `ApiError::validation("body", ...)` with JSON-pointer paths:
//! `from` pattern, `to`/`cc`/`bcc` max 50, `subject` 1..255, `scheduled_at`
//! date-time, attachments max 20, tag name/value pattern and 256 chars,
//! template slug 128, variable values (string ≤ 2000 or number ≤ 2^53 − 1)
//! for keys matching the variable key pattern (other keys are not checked), `idempotency_key` ≤ 500, batch 1..100.
//! Lengths are JS lengths. Optional fields may be absent but not `null`,
//! as in TypeBox. Unknown fields are dropped (Elysia's normalize).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiError, email_address::js_length, error::ApiFieldError};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::batch::BATCH_MAX_EMAILS;
use crate::{js::JS_WS, models::SendEmailBody};

/// `MailModel.MAX_ATTACHMENTS`: bounds the upload/URL fetches one send can
/// trigger.
pub const MAX_ATTACHMENTS: usize = 20;
const MAX_RECIPIENTS: usize = 50;
const SUBJECT_MAX: usize = 255;
const TAG_MAX: usize = 256;
const SLUG_MAX: usize = 128;
const VARIABLE_VALUE_MAX: usize = 2000;
const IDEMPOTENCY_KEY_MAX: usize = 500;
/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `emailPattern`. The display name may not contain angle brackets, so
/// "a <x@y.com> <z@w.com>" fails here; lists, groups and address-like
/// display names are rejected by the outbound guard.
static FROM_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	let ns = format!("[^{JS_WS}@<>]");
	let n = format!("[^{JS_WS}@]");
	Regex::new(&format!(
		r"^(?:[^<>]*<{ns}+@{ns}+\.{ns}+>|{n}+@{n}+\.{n}+)$"
	))
	.expect("from pattern")
});

/// `tagPattern`.
static TAG_PATTERN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]+$").expect("tag pattern"));

/// `variableKeyPattern` without the reserved-name lookahead (checked
/// separately; the regex crate has no lookaround).
static VARIABLE_KEY_PATTERN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_]{1,50}$").expect("variable key pattern"));
const RESERVED_VARIABLES: &[&str] = &["FIRST_NAME", "LAST_NAME", "EMAIL", "UNSUBSCRIBE_URL"];

const TAG_NAME_ERROR: &str = "The name of the email tag. It can only contain ASCII letters (a-z, A-Z), numbers (0-9), underscores (_), or dashes (-). It can contain no more than 256 characters.";
const TAG_VALUE_ERROR: &str = "The value of the email tag. It can only contain ASCII letters (a-z, A-Z), numbers (0-9), underscores (_), or dashes (-). It can contain no more than 256 characters.";
const VARIABLE_VALUE_ERROR: &str = "Variable value must be a string (max 2,000 characters) or a number (not greater than 2^53 - 1).";

/// Optional top-level fields of `sendEmailBody`.
const OPTIONAL_FIELDS: &[&str] = &[
	"cc",
	"bcc",
	"text",
	"html",
	"reply_to",
	"scheduled_at",
	"headers",
	"channel_id",
	"attachments",
	"tags",
	"template",
	"thread_id",
	"idempotency_key",
];
const OPTIONAL_ATTACHMENT_FIELDS: &[&str] = &["filename", "path", "content_type", "content_id"];
const OPTIONAL_TEMPLATE_FIELDS: &[&str] = &["id", "slug", "variables"];

/// Problems found so far, reported together as one 422.
#[derive(Default)]
struct Problems(Vec<ApiFieldError>);

impl Problems {
	fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
		self.0.push(ApiFieldError {
			path: path.into(),
			message: message.into(),
		});
	}

	fn into_result<T>(self, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation("body", self.0))
		}
	}
}

/// `POST /v1/send`. `body` is `None` when the request had no body.
pub fn send_email_body(body: Option<&Value>) -> Result<SendEmailBody, ApiError> {
	let mut problems = Problems::default();
	let Some(body) = body.filter(|body| body.is_object()) else {
		problems.add("/", "expected a JSON object");
		return Err(ApiError::validation("body", problems.0));
	};
	let email = check_email(&mut problems, "", body)?;
	problems.into_result(email)
}

/// `POST /v1/send/batch`: 1 to 100 emails, each a valid send body.
pub fn send_batch_body(body: Option<&Value>) -> Result<Vec<SendEmailBody>, ApiError> {
	let mut problems = Problems::default();
	let Some(items) = body.and_then(Value::as_array) else {
		problems.add("/", "expected a JSON array");
		return Err(ApiError::validation("body", problems.0));
	};
	if items.is_empty() || items.len() > BATCH_MAX_EMAILS {
		problems.add("/", format!("must have 1 to {BATCH_MAX_EMAILS} items"));
		return Err(ApiError::validation("body", problems.0));
	}
	let mut emails = Vec::with_capacity(items.len());
	for (index, item) in items.iter().enumerate() {
		let prefix = format!("/{index}");
		if !item.is_object() {
			problems.add(prefix, "expected a JSON object");
			continue;
		}
		emails.push(check_email(&mut problems, &prefix, item)?);
	}
	problems.into_result(emails)
}

/// One `sendEmailBody`: shape first (the first type error is a 422 on its
/// own), then every rule the types cannot express.
fn check_email(
	problems: &mut Problems,
	prefix: &str,
	raw: &Value,
) -> Result<SendEmailBody, ApiError> {
	let object = raw.as_object().expect("checked by the caller");
	reject_nulls(problems, prefix, object, OPTIONAL_FIELDS);
	if let Some(Value::Array(attachments)) = object.get("attachments") {
		for (index, attachment) in attachments.iter().enumerate() {
			if let Some(attachment) = attachment.as_object() {
				reject_nulls(
					problems,
					&format!("{prefix}/attachments/{index}"),
					attachment,
					OPTIONAL_ATTACHMENT_FIELDS,
				);
			}
		}
	}
	if let Some(Value::Object(template)) = object.get("template") {
		reject_nulls(
			problems,
			&format!("{prefix}/template"),
			template,
			OPTIONAL_TEMPLATE_FIELDS,
		);
	}
	if !problems.0.is_empty() {
		return Err(ApiError::validation(
			"body",
			std::mem::take(&mut problems.0),
		));
	}

	let email: SendEmailBody = deserialize(prefix, raw)?;

	if !FROM_PATTERN.is_match(&email.from) {
		problems.add(
			format!("{prefix}/from"),
			"must be an email address or `Name <email@domain>`",
		);
	}
	for (field, list) in [
		("to", Some(&email.to)),
		("cc", email.cc.as_ref()),
		("bcc", email.bcc.as_ref()),
	] {
		if let Some(crate::models::OneOrMany::Many(items)) = list
			&& items.len() > MAX_RECIPIENTS
		{
			problems.add(
				format!("{prefix}/{field}"),
				format!("must have at most {MAX_RECIPIENTS} items"),
			);
		}
	}
	if !(1..=SUBJECT_MAX).contains(&js_length(&email.subject)) {
		problems.add(
			format!("{prefix}/subject"),
			format!("must be 1 to {SUBJECT_MAX} characters"),
		);
	}
	if let Some(scheduled_at) = &email.scheduled_at
		&& !is_date_time(scheduled_at)
	{
		problems.add(
			format!("{prefix}/scheduled_at"),
			"must be a date-time (ISO 8601)",
		);
	}
	if let Some(attachments) = &email.attachments
		&& attachments.len() > MAX_ATTACHMENTS
	{
		problems.add(
			format!("{prefix}/attachments"),
			format!("must have at most {MAX_ATTACHMENTS} items"),
		);
	}
	for (index, tag) in email.tags.iter().flatten().enumerate() {
		if !is_tag(&tag.name) {
			problems.add(format!("{prefix}/tags/{index}/name"), TAG_NAME_ERROR);
		}
		if !is_tag(&tag.value) {
			problems.add(format!("{prefix}/tags/{index}/value"), TAG_VALUE_ERROR);
		}
	}
	if let Some(template) = &email.template {
		if template
			.slug
			.as_deref()
			.is_some_and(|slug| js_length(slug) > SLUG_MAX)
		{
			problems.add(
				format!("{prefix}/template/slug"),
				format!("must be at most {SLUG_MAX} characters"),
			);
		}
		// `t.Record(t.String({ pattern }), ...)` is TypeBox `patternProperties`
		// without `additionalProperties: false`: only keys matching the
		// pattern are checked; any other key (reserved names, `bad-key`, a
		// 51-character name) passes with any value, and is used.
		for (key, value) in template.variables.iter().flatten() {
			if is_variable_key(key) && !is_variable_value(value) {
				problems.add(
					format!("{prefix}/template/variables/{}", pointer_escape(key)),
					VARIABLE_VALUE_ERROR,
				);
			}
		}
	}
	if email
		.idempotency_key
		.as_deref()
		.is_some_and(|key| js_length(key) > IDEMPOTENCY_KEY_MAX)
	{
		problems.add(
			format!("{prefix}/idempotency_key"),
			format!("must be at most {IDEMPOTENCY_KEY_MAX} characters"),
		);
	}
	Ok(email)
}

fn reject_nulls(
	problems: &mut Problems,
	prefix: &str,
	object: &Map<String, Value>,
	fields: &[&str],
) {
	for field in fields {
		if object.get(*field).is_some_and(Value::is_null) {
			problems.add(format!("{prefix}/{field}"), "must not be null");
		}
	}
}

fn is_tag(value: &str) -> bool {
	TAG_PATTERN.is_match(value) && js_length(value) <= TAG_MAX
}

fn is_variable_key(key: &str) -> bool {
	VARIABLE_KEY_PATTERN.is_match(key) && !RESERVED_VARIABLES.contains(&key)
}

/// `t.Union([t.String({ maxLength: 2000 }), t.Number({ maximum: 2^53 - 1 })])`.
fn is_variable_value(value: &Value) -> bool {
	match value {
		Value::String(text) => js_length(text) <= VARIABLE_VALUE_MAX,
		Value::Number(number) => number.as_f64().is_some_and(|n| n <= MAX_SAFE_INTEGER),
		_ => false,
	}
}

/// `~` and `/` escaped for a JSON pointer segment.
fn pointer_escape(key: &str) -> String {
	key.replace('~', "~0").replace('/', "~1")
}

/// Elysia's `date-time` format: the strict RFC 3339 check
/// (`fullFormats["date-time"]`) or one of the looser ISO 8601, short and
/// formal date shapes it also matches, and then `new Date(value)` must be
/// valid. The Date step is modelled on Bun's (JavaScriptCore) parser:
/// ISO dates are checked for month 1-12 and day 1-31 only (`2026-02-30`
/// passes), `24:00:00` is midnight, leap seconds fail, and `a/b/yyyy` reads
/// `a` as the month.
pub fn is_date_time(value: &str) -> bool {
	let temp = value.replace('"', "");
	full_date_time(&temp) || iso8601(&temp) || short_date(&temp) || FORMAL_DATE.is_match(&temp)
}

/// `getDateTime(strictTimeZone = true)`, then the Date parse.
fn full_date_time(value: &str) -> bool {
	let parts: Vec<&str> = value
		.split(|c: char| c == 't' || c == 'T' || reloop_service::email_address::is_js_whitespace(c))
		.collect();
	parts.len() == 2 && full_date(parts[0]) && full_time(parts[1])
}

static DATE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"^(\d\d\d\d)-(\d\d)-(\d\d)$").expect("date"));
static TIME: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)^(\d\d):(\d\d):(\d\d(?:\.\d+)?)(z|([+-])(\d\d)(?::?(\d\d))?)?$").expect("time")
});

fn is_leap_year(year: i64) -> bool {
	year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn full_date(value: &str) -> bool {
	const DAYS: [i64; 13] = [0, 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
	let Some(caps) = DATE.captures(value) else {
		return false;
	};
	let n = |i: usize| caps[i].parse::<i64>().unwrap_or(0);
	let (year, month, day) = (n(1), n(2), n(3));
	let max = if month == 2 && is_leap_year(year) {
		29
	} else {
		DAYS.get(month as usize).copied().unwrap_or(0)
	};
	(1..=12).contains(&month) && day >= 1 && day <= max
}

/// `getTime(true)` without its leap-second branch: `new Date()` rejects
/// second 60 anyway.
fn full_time(value: &str) -> bool {
	let Some(caps) = TIME.captures(value) else {
		return false;
	};
	let int = |i: usize| {
		caps.get(i)
			.map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0))
	};
	let sec: f64 = caps[3].parse().unwrap_or(0.0);
	caps.get(4).is_some()
		&& int(6) <= 23
		&& int(7) <= 59
		&& int(1) <= 23
		&& int(2) <= 59
		&& sec < 60.0
}

/// `isISO8601`'s three shapes (fractional seconds, seconds, minutes only),
/// each with a zone. The TS regex is unanchored, but anything around the
/// match makes `new Date` invalid, so this matches the whole value.
static ISO8601: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^\d{4}-([01]\d)-([0-3]\d)T([0-2]\d):([0-5]\d)(?::([0-5]\d)(\.\d+)?)?(?:[+-]([0-2]\d):[0-5]\d|Z)$",
	)
	.expect("iso8601")
});

fn iso8601(value: &str) -> bool {
	let Some(caps) = ISO8601.captures(value) else {
		return false;
	};
	let int = |i: usize| {
		caps.get(i)
			.map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0))
	};
	let zero_fraction = caps
		.get(6)
		.is_none_or(|m| m.as_str().bytes().skip(1).all(|b| b == b'0'));
	let (month, day, hour, minute, second) = (int(1), int(2), int(3), int(4), int(5));
	(1..=12).contains(&month)
		&& (1..=31).contains(&day)
		&& (hour <= 23 || (hour == 24 && minute == 0 && second == 0 && zero_fraction))
		&& int(7) <= 23
}

/// `isShortenDate`: `05/08/2026`, `2026-12-31 10:30 PM`, ...
static SHORT_DATE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^(?:(?:(0?[1-9]|[12][0-9]|3[01])[/\s-](?:0?[1-9]|1[0-2])[/\s-](?:19|20)\d{2})|(?:(?:19|20)\d{2}[/\s-](?:0?[1-9]|1[0-2])[/\s-](?:0?[1-9]|[12][0-9]|3[01])))(?:\s(?:1[012]|0?[1-9]):[0-5][0-9](?::[0-5][0-9])?(?:\s[AP]M)?)?$",
	)
	.expect("short date")
});

/// A day-first match only parses when its first number is a month.
fn short_date(value: &str) -> bool {
	let Some(caps) = SHORT_DATE.captures(value) else {
		return false;
	};
	caps.get(1)
		.is_none_or(|first| first.as_str().parse::<u32>().is_ok_and(|n| n <= 12))
}

/// `isFormalDate`: `Date.prototype.toString()` output.
static FORMAL_DATE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^(?:Sun|Mon|Tue|Wed|Thu|Fri|Sat)\s(?:Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)\s\d{2}\s\d{4}\s\d{2}:\d{2}:\d{2}\sGMT(?:\+|-)\d{4}\s\([^)]+\)$",
	)
	.expect("formal date")
});

/// Deserializes one email, reporting the first type error at its path.
fn deserialize<T: DeserializeOwned>(prefix: &str, body: &Value) -> Result<T, ApiError> {
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = format!("{prefix}{}", json_pointer(error.path()));
		// serde reports a missing field at its parent object; point at the
		// field itself so `{}` is reported at `/from`, not `/`.
		if let Some(field) = missing_field(&message) {
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		if path.is_empty() {
			path = "/".into();
		}
		ApiError::validation(
			"body",
			vec![ApiFieldError {
				path,
				message: friendly(&message),
			}],
		)
	})
}

/// serde's untagged-enum message names a Rust type; say what TypeBox did.
fn friendly(message: &str) -> String {
	if message.contains("untagged enum OneOrMany") {
		"expected a string or an array of strings".into()
	} else {
		message.to_string()
	}
}

/// `tags[0].name` as the JSON pointer `/tags/0/name` (empty for the root).
fn json_pointer(path: &serde_path_to_error::Path) -> String {
	use serde_path_to_error::Segment;

	path.iter()
		.map(|segment| match segment {
			Segment::Seq { index } => format!("/{index}"),
			Segment::Map { key } => format!("/{}", pointer_escape(key)),
			Segment::Enum { variant } => format!("/{variant}"),
			Segment::Unknown => String::new(),
		})
		.collect()
}

/// The field named by serde's "missing field `name`" message.
fn missing_field(message: &str) -> Option<&str> {
	message.strip_prefix("missing field `")?.split('`').next()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn base() -> Value {
		json!({"from": "Acme <hi@acme.com>", "to": "a@b.com", "subject": "Hi"})
	}

	fn paths(error: ApiError) -> Vec<String> {
		assert_eq!(error.status.as_u16(), 422);
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	fn with(field: &str, value: Value) -> Value {
		let mut body = base();
		body[field] = value;
		body
	}

	#[test]
	fn accepts_a_minimal_body_and_drops_unknown_fields() {
		let body = send_email_body(Some(&with("unknown", json!(1)))).unwrap();
		assert_eq!(body.from, "Acme <hi@acme.com>");
		assert_eq!(
			serde_json::to_value(&body).unwrap(),
			json!({"from": "Acme <hi@acme.com>", "to": "a@b.com", "subject": "Hi"})
		);
	}

	#[test]
	fn requires_an_object_with_from_to_subject() {
		assert_eq!(paths(send_email_body(None).unwrap_err()), vec!["/"]);
		assert_eq!(
			paths(send_email_body(Some(&json!([]))).unwrap_err()),
			vec!["/"]
		);
		assert_eq!(
			paths(send_email_body(Some(&json!({"to": "a@b.com", "subject": "x"}))).unwrap_err()),
			vec!["/from"]
		);
		assert_eq!(
			paths(send_email_body(Some(&with("to", json!(5)))).unwrap_err()),
			vec!["/to"]
		);
	}

	#[test]
	fn from_pattern() {
		for ok in ["a@b.co", "Name <a@b.co>", "<a@b.co>", "\"Q\" <a.b@c.d.e>"] {
			assert!(FROM_PATTERN.is_match(ok), "{ok}");
		}
		for bad in [
			"a@b",
			"ab.co",
			"a b@c.co",
			"a <x@y.com> <z@w.com>",
			"a@b.co\u{feff}",
			"Name <a b@c.co>",
		] {
			assert!(!FROM_PATTERN.is_match(bad), "{bad}");
		}
		assert_eq!(
			paths(send_email_body(Some(&with("from", json!("nope")))).unwrap_err()),
			vec!["/from"]
		);
	}

	#[test]
	fn recipient_and_subject_limits() {
		let fifty: Vec<String> = (0..50).map(|i| format!("u{i}@x.co")).collect();
		assert!(send_email_body(Some(&with("to", json!(fifty)))).is_ok());
		let fifty_one: Vec<String> = (0..51).map(|i| format!("u{i}@x.co")).collect();
		assert_eq!(
			paths(send_email_body(Some(&with("bcc", json!(fifty_one)))).unwrap_err()),
			vec!["/bcc"]
		);
		assert_eq!(
			paths(send_email_body(Some(&with("subject", json!("")))).unwrap_err()),
			vec!["/subject"]
		);
		assert!(send_email_body(Some(&with("subject", json!("é".repeat(255))))).is_ok());
		assert_eq!(
			paths(send_email_body(Some(&with("subject", json!("😀".repeat(128))))).unwrap_err()),
			vec!["/subject"]
		);
	}

	#[test]
	fn optional_fields_may_not_be_null() {
		assert_eq!(
			paths(send_email_body(Some(&with("cc", Value::Null))).unwrap_err()),
			vec!["/cc"]
		);
		assert_eq!(
			paths(send_email_body(Some(&with("template", json!({"slug": null})))).unwrap_err()),
			vec!["/template/slug"]
		);
		// `content` is `t.Unknown()`: null is fine.
		assert!(send_email_body(Some(&with("attachments", json!([{"content": null}])))).is_ok());
	}

	#[test]
	fn attachments_tags_template_and_key() {
		let attachments: Vec<Value> = (0..21).map(|_| json!({"path": "https://x.co/a"})).collect();
		assert_eq!(
			paths(send_email_body(Some(&with("attachments", json!(attachments)))).unwrap_err()),
			vec!["/attachments"]
		);
		let error = send_email_body(Some(&with(
			"tags",
			json!([{"name": "ok_1", "value": "bad value"}, {"name": "x".repeat(257), "value": "v"}]),
		)))
		.unwrap_err();
		assert_eq!(
			error.body.errors.as_ref().unwrap()[0].message,
			TAG_VALUE_ERROR
		);
		assert_eq!(paths(error), vec!["/tags/0/value", "/tags/1/name"]);
		assert_eq!(
			paths(send_email_body(Some(&with("tags", json!([{"name": "a"}])))).unwrap_err()),
			vec!["/tags/0/value"]
		);
		assert_eq!(
			paths(
				send_email_body(Some(&with("template", json!({"slug": "s".repeat(129)}))))
					.unwrap_err()
			),
			vec!["/template/slug"]
		);
		let error = send_email_body(Some(&with(
			"template",
			json!({"id": "t", "variables": {
				"name": "x",
				"count": 9007199254740991u64,
				"EMAIL": "x",
				"bad-key": 1,
				"big": 9007199254740992u64,
				"long": "x".repeat(2001),
				"flag": true,
			}}),
		)))
		.unwrap_err();
		assert_eq!(
			paths(error),
			vec![
				"/template/variables/big",
				"/template/variables/long",
				"/template/variables/flag",
			]
		);
		// Keys outside the pattern are not checked (TypeBox
		// `patternProperties`), whatever their value; recorded in Bun.
		let email = send_email_body(Some(&with(
			"template",
			json!({"id": "t", "variables": {
				"FIRST_NAME": "x",
				"EMAIL": true,
				"bad-key": {"a": 1},
				"": null,
				"kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk": "x".repeat(3000),
			}}),
		)))
		.unwrap();
		assert_eq!(
			email.template.unwrap().variables.unwrap().len(),
			5,
			"kept for the template"
		);
		assert_eq!(
			paths(
				send_email_body(Some(&with("idempotency_key", json!("k".repeat(501)))))
					.unwrap_err()
			),
			vec!["/idempotency_key"]
		);
	}

	/// Expectations recorded from the TS service (Elysia 1.4 on Bun).
	#[test]
	fn scheduled_at_is_a_date_time() {
		for ok in [
			"2026-08-05T11:52:01.858Z",
			"2026-08-05T11:52:01+02:00",
			"2026-08-05 11:52:01Z",
			"2026-08-05t11:52:01z",
			"2026-08-05T11:52Z",
			"2024-02-29T00:00:00Z",
			"2025-02-29T00:00:00Z",
			"2026-02-30T00:00:00Z",
			"2026-08-05T24:00:00Z",
			"2026-08-05",
			"2026-8-5",
			"2026/12/31",
			"2026 12 31",
			"05/08/2026",
			"1/1/2026 1:05",
			"2026-12-31 10:30 PM",
			"2026-08-05T11:52:01.858+0200",
			"2026-08-05T11:52:01+23:59",
			"2026-08-05T11:52:01.1234567Z",
			"2026-08-05T11:52:01Z\"",
			"Mon Jan 05 2026 10:00:00 GMT+0000 (Coordinated Universal Time)",
		] {
			assert!(is_date_time(ok), "{ok}");
		}
		for bad in [
			"tomorrow",
			"2026-08-05T11:52:01",
			"2026-12-31T23:59:60Z",
			"31/12/2026",
			"13/01/2026 10:00 AM",
			"12-31-2026",
			"2026-08-05T25:00Z",
			"2026-08-05T24:30:00Z",
			"2026-13-05T11:52Z",
			"2026-08-35T11:52Z",
			"x 2026-08-05T11:52Z y",
			"2026-08-05T11:52:01.858+02:00 ",
			"2026-08-05T11:52:01.858-25:00",
			"2026-08-05 11:52:01 +02:00",
			"2026-08-05T11:52:61Z",
		] {
			assert!(!is_date_time(bad), "{bad}");
		}
		assert_eq!(
			paths(send_email_body(Some(&with("scheduled_at", json!("soon")))).unwrap_err()),
			vec!["/scheduled_at"]
		);
	}

	#[test]
	fn batch_bounds_and_item_paths() {
		assert_eq!(
			paths(send_batch_body(Some(&json!([]))).unwrap_err()),
			vec!["/"]
		);
		assert_eq!(
			paths(send_batch_body(Some(&base())).unwrap_err()),
			vec!["/"]
		);
		let many: Vec<Value> = (0..101).map(|_| base()).collect();
		assert_eq!(
			paths(send_batch_body(Some(&json!(many))).unwrap_err()),
			vec!["/"]
		);
		let hundred: Vec<Value> = (0..100).map(|_| base()).collect();
		assert_eq!(send_batch_body(Some(&json!(hundred))).unwrap().len(), 100);
		assert_eq!(
			paths(
				send_batch_body(Some(&json!([base(), {"to": "a@b.co", "subject": "x"}])))
					.unwrap_err()
			),
			vec!["/1/from"]
		);
		assert_eq!(
			paths(send_batch_body(Some(&json!([base(), with("subject", json!(""))]))).unwrap_err()),
			vec!["/1/subject"]
		);
	}
}
