//! `lib/crypto.ts`: single tamper-proof base64url tracking tokens
//! (`{ id, [url], [nt], s }`, `s` = first 16 hex of HMAC-SHA256).
//! `signTrackingUrl` is not ported: nothing called it.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reloop_send::template_vars::js_string;
use ring::hmac;
use serde_json::{Map, Value};

/// `OpenTrackingPayload` / `ClickTrackingPayload`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackingPayload {
	/// emailLogId.
	pub id: String,
	/// Destination URL (click tokens only).
	pub url: Option<String>,
	/// `nt: 1`: redirect without recording a click.
	pub no_track: bool,
}

/// `createHmac("sha256", secret).update(content).digest("hex").slice(0, 16)`.
fn short_hmac(content: &str, secret: &str) -> String {
	let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
	let tag = hmac::sign(&key, content.as_bytes());
	let mut hex = hex::encode(tag.as_ref());
	hex.truncate(16);
	hex
}

/// `encodeTrackingToken`: `{ id, [url], s }` where `s` = HMAC-SHA256 of
/// `id` (open) or `[nt:]id:url` (click), as base64url JSON without padding.
pub fn encode_tracking_token(payload: &TrackingPayload, secret: &str) -> String {
	let no_track = payload.url.is_some() && payload.no_track;
	let signed_content = match &payload.url {
		Some(url) => format!("{}{}:{url}", if no_track { "nt:" } else { "" }, payload.id),
		None => payload.id.clone(),
	};
	let sig = short_hmac(&signed_content, secret);

	let mut token = Map::new();
	token.insert("id".into(), Value::String(payload.id.clone()));
	if let Some(url) = &payload.url {
		token.insert("url".into(), Value::String(url.clone()));
		if no_track {
			token.insert("nt".into(), Value::from(1));
		}
	}
	token.insert("s".into(), Value::String(sig));
	URL_SAFE_NO_PAD.encode(Value::Object(token).to_string())
}

/// `Buffer.from(token, "base64url")` as Bun decodes it: both alphabets,
/// characters outside them skipped, decoding stops at `=`, and a trailing
/// partial byte is dropped.
pub(crate) fn decode_base64url_lenient(token: &str) -> Vec<u8> {
	let mut out = Vec::with_capacity(token.len() * 3 / 4);
	let mut bits: u32 = 0;
	let mut nbits = 0u8;
	for b in token.bytes() {
		let value = match b {
			b'A'..=b'Z' => b - b'A',
			b'a'..=b'z' => b - b'a' + 26,
			b'0'..=b'9' => b - b'0' + 52,
			b'+' | b'-' => 62,
			b'/' | b'_' => 63,
			b'=' => break,
			_ => continue,
		};
		bits = (bits << 6) | u32::from(value);
		nbits += 6;
		if nbits >= 8 {
			nbits -= 8;
			out.push((bits >> nbits) as u8);
			bits &= (1 << nbits) - 1;
		}
	}
	out
}

/// JS truthiness of a JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
	match value {
		Value::Null => false,
		Value::Bool(b) => *b,
		Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
		Value::String(s) => !s.is_empty(),
		Value::Array(_) | Value::Object(_) => true,
	}
}

/// `decodeTrackingToken`: the payload when the signature is valid, `None`
/// when the token is malformed or tampered.
pub fn decode_tracking_token(token: &str, secret: &str) -> Option<TrackingPayload> {
	let bytes = decode_base64url_lenient(token);
	let json = String::from_utf8_lossy(&bytes);
	let parsed: Value = serde_json::from_str(&json).ok()?;
	// `obj.id` on null throws (caught); on other primitives it is undefined.
	let Value::Object(obj) = parsed else {
		return None;
	};
	let id = obj.get("id").filter(|v| truthy(v))?;
	let s = obj.get("s").filter(|v| truthy(v))?;

	let no_track = obj.get("nt").and_then(Value::as_f64) == Some(1.0);
	let url = obj.get("url").filter(|v| truthy(v));
	let signed_content = match url {
		Some(url) => format!(
			"{}{}:{}",
			if no_track { "nt:" } else { "" },
			js_string(id),
			js_string(url)
		),
		// `hmac.update(obj.id)` throws for anything but a string.
		None => match id {
			Value::String(id) => id.clone(),
			_ => return None,
		},
	};

	// Constant time (TS: `!==`); a non-string `s` never matches.
	let expected = short_hmac(&signed_content, secret);
	if !s
		.as_str()
		.is_some_and(|s| reloop_service::auth::timing_safe_eq(s, &expected))
	{
		return None;
	}

	Some(TrackingPayload {
		id: js_string(id),
		url: url.map(js_string),
		no_track,
	})
}

/// The token's `url` as the JSON value it was signed with. TS kept the
/// decoded payload's types, so a numeric `url` is stored (event metadata)
/// and published (`email.clicked`) as a number. Call after
/// [`decode_tracking_token`] accepted the token.
pub fn raw_url_value(token: &str) -> Option<Value> {
	let bytes = decode_base64url_lenient(token);
	match serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)).ok()? {
		Value::Object(mut obj) => obj.remove("url"),
		_ => None,
	}
}

/// Ported from `test/tracking-token.test.ts`.
#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const SECRET: &str = "test_tracking_secret";

	fn parse(token: &str) -> Map<String, Value> {
		match serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token).unwrap()).unwrap() {
			Value::Object(map) => map,
			_ => panic!("token is not an object"),
		}
	}

	fn b64(value: Value) -> String {
		URL_SAFE_NO_PAD.encode(value.to_string())
	}

	fn click(url: &str, no_track: bool) -> TrackingPayload {
		TrackingPayload {
			id: "log_1".into(),
			url: Some(url.into()),
			no_track,
		}
	}

	#[test]
	fn round_trips_tracked_and_redirect_only_links() {
		let tracked = encode_tracking_token(&click("https://example.com/a?x=1", false), SECRET);
		assert_eq!(
			decode_tracking_token(&tracked, SECRET),
			Some(click("https://example.com/a?x=1", false))
		);

		let untracked = encode_tracking_token(&click("https://example.com/a?x=1", true), SECRET);
		assert_eq!(
			decode_tracking_token(&untracked, SECRET),
			Some(click("https://example.com/a?x=1", true))
		);
	}

	#[test]
	fn rejects_unsigned_and_tampered_tokens() {
		let unsigned = b64(json!({ "url": "https://evil.example/phish" }));
		assert_eq!(decode_tracking_token(&unsigned, SECRET), None);

		let tracked = encode_tracking_token(&click("https://example.com/a", false), SECRET);
		let parsed = parse(&tracked);
		let mut flipped = parsed.clone();
		flipped.insert("nt".into(), json!(1));
		assert_eq!(
			decode_tracking_token(&b64(Value::Object(flipped)), SECRET),
			None
		);
		let mut retargeted = parsed.clone();
		retargeted.insert("url".into(), json!("https://evil.example/"));
		assert_eq!(
			decode_tracking_token(&b64(Value::Object(retargeted)), SECRET),
			None
		);

		let untracked = encode_tracking_token(&click("https://example.com/a", true), SECRET);
		let mut rest = parse(&untracked);
		rest.shift_remove("nt");
		let mut promoted = rest.clone();
		promoted.insert("url".into(), json!("https://example.com/a:nt"));
		assert_eq!(
			decode_tracking_token(&b64(Value::Object(promoted)), SECRET),
			None
		);
		let mut prefixed = rest.clone();
		prefixed.insert("url".into(), json!("nt:log_1:https://example.com/a"));
		assert_eq!(
			decode_tracking_token(&b64(Value::Object(prefixed)), SECRET),
			None
		);
	}

	/// Byte-for-byte what `lib/crypto.ts` produces (checked with Bun).
	#[test]
	fn matches_the_ts_encoding() {
		let open = TrackingPayload {
			id: "log_1".into(),
			url: None,
			no_track: false,
		};
		let token = encode_tracking_token(&open, SECRET);
		let obj = parse(&token);
		assert_eq!(obj.keys().collect::<Vec<_>>(), vec!["id", "s"]);
		assert_eq!(obj["s"], json!(short_hmac("log_1", SECRET)));
		let untracked = parse(&encode_tracking_token(
			&click("https://x.test/", true),
			SECRET,
		));
		assert_eq!(
			untracked.keys().collect::<Vec<_>>(),
			vec!["id", "url", "nt", "s"]
		);
		assert_eq!(token, "eyJpZCI6ImxvZ18xIiwicyI6IjExYWUyZTJlYWExNTBmYWIifQ");
		assert_eq!(
			encode_tracking_token(&click("https://example.com/a?x=1&y=é", true), SECRET),
			"eyJpZCI6ImxvZ18xIiwidXJsIjoiaHR0cHM6Ly9leGFtcGxlLmNvbS9hP3g9MSZ5PcOpIiwibnQiOjEsInMiOiI5OWI3MjBiYTcwYWEwZGY5In0"
		);
		assert_eq!(decode_tracking_token(&token, SECRET), Some(open));
	}

	#[test]
	fn rejects_wrong_or_non_string_signatures() {
		let token = encode_tracking_token(&click("https://example.com/", false), SECRET);
		let mut obj = parse(&token);
		let good = obj["s"].as_str().unwrap().to_string();
		let mut wrong = good.clone();
		wrong.replace_range(15..16, if good.ends_with('0') { "1" } else { "0" });
		for s in [
			json!(wrong),
			json!(&good[..15]),
			json!(format!("{good}0")),
			json!(1),
		] {
			obj.insert("s".into(), s.clone());
			assert_eq!(
				decode_tracking_token(&b64(Value::Object(obj.clone())), SECRET),
				None,
				"{s}"
			);
		}
	}

	#[test]
	fn decodes_leniently_like_bun() {
		let token = encode_tracking_token(&click("https://example.com/", false), SECRET);
		for variant in [
			format!("{token}="),
			format!("{token}."),
			format!("{} {}", &token[..10], &token[10..]),
			token.replace('_', "/").replace('-', "+"),
		] {
			assert_eq!(
				decode_tracking_token(&variant, SECRET),
				Some(click("https://example.com/", false)),
				"{variant}"
			);
		}
		assert_eq!(decode_tracking_token("", SECRET), None);
		assert_eq!(decode_tracking_token("bnVsbA", SECRET), None); // "null"
	}

	#[test]
	fn raw_url_keeps_the_json_type() {
		let signed = short_hmac("log_1:5", SECRET);
		let token = b64(json!({"id": "log_1", "url": 5, "s": signed}));
		let payload = decode_tracking_token(&token, SECRET).unwrap();
		assert_eq!(payload.url.as_deref(), Some("5"));
		assert_eq!(raw_url_value(&token), Some(json!(5)));
		let token = encode_tracking_token(&click("https://example.com/", false), SECRET);
		assert_eq!(raw_url_value(&token), Some(json!("https://example.com/")));
	}
}
