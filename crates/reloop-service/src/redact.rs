//! Secret redaction for audit logs, shared by the services that publish
//! `log.created` and by the log service that stores it (a copy of
//! `logs/src/ingest/redact.rs`, which can switch to this one).
//!
//! Audit logs are readable by organization members, so secrets must never be
//! stored in them, whichever service sent the log:
//!
//! - **Secret-named fields** (`password`, `token`, `authorization`, ...;
//!   see [`is_secret_field`]) have their value replaced, at any depth and
//!   whatever it holds.
//! - **Reloop API keys** (`rl_<env>_<secret>`) are replaced wherever they
//!   appear: in any case, glued to other text (`token_rl_prod_…`),
//!   percent-encoded (`rl%5Fprod%5F…`), inside `Basic` credentials
//!   (base64 of `user:rl_…`), in string values and in object keys.
//!
//! A match is replaced with [`REDACTED`]. Matching errs towards redacting:
//! snake_case text that merely looks like a key is redacted too.

use std::{borrow::Cow, sync::LazyLock};

use base64::{
	Engine,
	engine::general_purpose::{STANDARD_PAD_INDIFFERENT, URL_SAFE_PAD_INDIFFERENT},
};
use percent_encoding::percent_decode_str;
use regex::Regex;
use serde_json::{Map, Value};

/// `rl_<env>_<secret>` in any case, with no word boundary before it, so a
/// key glued to other text (`token_rl_prod_…`, `xrl_…`) is still found.
static API_KEY: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)rl_[a-z]+_[a-z0-9_-]{16,}").unwrap());

/// The credentials of `Basic <base64>`.
static BASIC_CREDENTIALS: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)\bbasic\s+([a-z0-9+/_=-]{8,})").unwrap());

pub const REDACTED: &str = "[redacted]";

/// Field names whose values are always secret, compared without case,
/// `-` or `_` (so `apiKey`, `api_key`, `X-API-Key` and `x_api_key` match).
const SECRET_FIELDS: [&str; 3] = ["key", "xapikey", "cookie"];

/// Secret words matched at the END of a field name, so compound names are
/// caught too: `webhookSecret`, `accessToken`, `smtpPassword`,
/// `clientSecret`, `privateKey`, `proxyAuthorization`. A bare `key` stays an
/// exact match above: as a suffix it would also hide `idempotencyKey` or an
/// event's `key`, which audit logs need.
const SECRET_SUFFIXES: [&str; 8] = [
	"apikey",
	"authorization",
	"password",
	"passwd",
	"token",
	"secret",
	"privatekey",
	"credentials",
];

/// Whether a JSON field of this name holds a secret.
pub fn is_secret_field(name: &str) -> bool {
	let normalized: String = name
		.chars()
		.filter(|c| !matches!(c, '-' | '_'))
		.flat_map(char::to_lowercase)
		.collect();
	SECRET_FIELDS.contains(&normalized.as_str())
		|| SECRET_SUFFIXES
			.iter()
			.any(|suffix| normalized.ends_with(suffix))
}

/// `text` with every API key replaced. Borrowed when there is none, which
/// is almost always.
pub fn redact_text(text: &str) -> Cow<'_, str> {
	let mut text = API_KEY.replace_all(text, REDACTED);
	// A percent-encoded key only shows once decoded; the stored text is
	// then the decoded one, redacted.
	if text.contains('%') {
		let decoded = percent_decode_str(&text).decode_utf8_lossy();
		if API_KEY.is_match(&decoded) {
			text = Cow::Owned(API_KEY.replace_all(&decoded, REDACTED).into_owned());
		}
	}
	if BASIC_CREDENTIALS.is_match(&text)
		&& let Cow::Owned(replaced) = redact_basic_credentials(&text)
	{
		text = Cow::Owned(replaced);
	}
	text
}

/// Replaces `Basic` credentials whose decoded `user:password` holds a key.
fn redact_basic_credentials(text: &str) -> Cow<'_, str> {
	BASIC_CREDENTIALS.replace_all(text, |captures: &regex::Captures<'_>| {
		let whole = &captures[0];
		let encoded = &captures[1];
		let decoded = STANDARD_PAD_INDIFFERENT
			.decode(encoded)
			.or_else(|_| URL_SAFE_PAD_INDIFFERENT.decode(encoded));
		match decoded {
			Ok(bytes) if API_KEY.is_match(&String::from_utf8_lossy(&bytes)) => {
				format!("{}{REDACTED}", &whole[..whole.len() - encoded.len()])
			}
			_ => whole.to_string(),
		}
	})
}

/// `value` with secrets removed (see the module docs), recursing through
/// arrays and objects.
pub fn redact_secrets(mut value: Value) -> Value {
	redact_in_place(&mut value);
	value
}

/// Edits the value where it is, so a log without secrets is not copied.
fn redact_in_place(value: &mut Value) {
	match value {
		Value::String(text) => {
			if let Cow::Owned(redacted) = redact_text(text) {
				*text = redacted;
			}
		}
		Value::Array(items) => items.iter_mut().for_each(redact_in_place),
		Value::Object(map) => {
			if map
				.keys()
				.any(|key| matches!(redact_text(key), Cow::Owned(_)))
			{
				*map = std::mem::take(map)
					.into_iter()
					.map(|(key, value)| (redact_text(&key).into_owned(), value))
					.collect::<Map<_, _>>();
			}
			for (key, value) in map.iter_mut() {
				if is_secret_field(key) && !value.is_null() {
					*value = Value::String(REDACTED.to_string());
				} else {
					redact_in_place(value);
				}
			}
		}
		_ => {}
	}
}

/// [`redact_text`] over an optional text column.
pub fn redact_column(value: &mut Option<String>) {
	if let Some(text) = value {
		redact_string(text);
	}
}

/// [`redact_text`] over a text column.
pub fn redact_string(text: &mut String) {
	if let Cow::Owned(redacted) = redact_text(text) {
		*text = redacted;
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const KEY: &str = "rl_prod_AbCdEfGhIjKlMnOpQrStUvWxYz0";

	fn leaks(value: &Value) -> bool {
		value
			.to_string()
			.to_lowercase()
			.contains("abcdefghijklmnop")
	}

	#[test]
	fn removes_api_keys_anywhere_in_nested_metadata() {
		let out = redact_secrets(json!({
			"id": "api_key_123",
			"nested": { "list": [KEY, "ok"], "note": format!("use {KEY} here") },
			"count": 3,
			"enabled": true,
			"missing": null,
		}));
		assert_eq!(
			out,
			json!({
				"id": "api_key_123",
				"nested": { "list": [REDACTED, "ok"], "note": format!("use {REDACTED} here") },
				"count": 3,
				"enabled": true,
				"missing": null,
			})
		);
	}

	#[test]
	fn leaves_ordinary_values_alone() {
		let meta = json!({
			"name": "Production",
			"start": "rl_prod_AbCdEfG",
			"ids": ["api_key_1"],
			"apiKeyId": "key_123",
			"keyword": "hello",
			"url": "https://example.test/a%20b",
			"auth": "Basic dXNlcjpwYXNzd29yZA==",
		});
		assert_eq!(redact_secrets(meta.clone()), meta);
	}

	#[test]
	fn several_keys_and_both_separators() {
		assert_eq!(
			redact_secrets(json!(
				"a rl_test_abcd_efgh-ijkl_mnop b rl_live_0123456789abcdef!"
			)),
			json!("a [redacted] b [redacted]!")
		);
	}

	// One test per bypass of the old `\brl_[a-z]+_...` pattern.

	#[test]
	fn url_encoded_keys() {
		let out = redact_secrets(json!({
			"url": "https://x.test/cb?key=rl%5Fprod%5FAbCdEfGhIjKlMnOpQr&x=1",
			"fully": "%72%6C%5F%70%72%6F%64%5F%41%62%43%64%45%66%47%68%49%6A%4B%6C%4D%6E%4F%70%51%72",
		}));
		assert!(!leaks(&out), "{out}");
		assert_eq!(out["url"], "https://x.test/cb?key=[redacted]&x=1");
		assert_eq!(out["fully"], REDACTED);
	}

	#[test]
	fn keys_glued_to_other_text() {
		for glued in [
			"token_rl_prod_AbCdEfGhIjKlMnOpQr",
			"xrl_prod_AbCdEfGhIjKlMnOpQr",
			"érl_prod_AbCdEfGhIjKlMnOpQr",
		] {
			let out = redact_secrets(json!(glued));
			assert!(!leaks(&out), "{glued}");
		}
		assert_eq!(
			redact_secrets(json!("token_rl_prod_AbCdEfGhIjKlMnOpQr")),
			json!("token_[redacted]")
		);
	}

	#[test]
	fn uppercase_keys() {
		for upper in ["RL_PROD_ABCDEFGHIJKLMNOPQR", "Rl_Prod_AbCdEfGhIjKlMnOpQr"] {
			assert_eq!(redact_secrets(json!(upper)), json!(REDACTED), "{upper}");
		}
	}

	#[test]
	fn keys_used_as_json_object_keys() {
		let out = redact_secrets(json!({ KEY: 1, "nested": { format!("x-{KEY}"): { "a": KEY } } }));
		assert!(!leaks(&out), "{out}");
		assert_eq!(out[REDACTED], 1);
		assert_eq!(out["nested"]["x-[redacted]"]["a"], REDACTED);
	}

	#[test]
	fn keys_in_nested_arrays() {
		let out = redact_secrets(json!([[["ok", [KEY]]], { "deep": [[{ "v": [KEY] }]] }]));
		assert!(!leaks(&out), "{out}");
		assert_eq!(out[0][0][1][0], REDACTED);
	}

	#[test]
	fn basic_auth_credentials_holding_a_key() {
		let credentials = base64::engine::general_purpose::STANDARD.encode(format!("api:{KEY}"));
		let header = format!("Basic {credentials}");
		let out = redact_secrets(json!({
			"headers": [format!("Authorization: {header}")],
			"curl": format!("curl -H 'authorization: basic {credentials}' https://x.test"),
		}));
		assert!(!out.to_string().contains(&credentials), "{out}");
		assert_eq!(out["headers"][0], "Authorization: Basic [redacted]");
	}

	#[test]
	fn secret_named_fields_are_dropped_at_any_depth() {
		let out = redact_secrets(json!({
			"password": "hunter2",
			"profile": { "apiKey": "anything", "api_key": 12345, "X-API-Key": ["a"] },
			"headers": [{ "Authorization": "Bearer abc", "Cookie": "session=1", "accept": "*/*" }],
			"token": { "nested": "object" },
			"secret": null,
			"key": KEY,
		}));
		assert_eq!(
			out,
			json!({
				"password": REDACTED,
				"profile": { "apiKey": REDACTED, "api_key": REDACTED, "X-API-Key": REDACTED },
				"headers": [{ "Authorization": REDACTED, "Cookie": REDACTED, "accept": "*/*" }],
				"token": REDACTED,
				"secret": null,
				"key": REDACTED,
			})
		);
		assert!(is_secret_field("x_api_key"));
		assert!(!is_secret_field("apiKeyId"));
		assert!(!is_secret_field("keys"));
		// Compound secret names are caught by their ending...
		for name in [
			"webhookSecret",
			"accessToken",
			"refresh_token",
			"smtpPassword",
			"clientSecret",
			"privateKey",
			"Proxy-Authorization",
			"awsCredentials",
		] {
			assert!(is_secret_field(name), "{name}");
		}
		// ...but ids, counts and ordinary keys stay readable.
		for name in [
			"idempotencyKey",
			"eventKey",
			"tokenCount",
			"maxTokens",
			"secretId",
			"passwordless",
		] {
			assert!(!is_secret_field(name), "{name}");
		}
	}

	#[test]
	fn text_columns() {
		let mut column = Some(format!("event.{KEY}"));
		redact_column(&mut column);
		assert_eq!(column.as_deref(), Some("event.[redacted]"));
		let mut plain = "api_key.created".to_string();
		redact_string(&mut plain);
		assert_eq!(plain, "api_key.created");
	}
}
