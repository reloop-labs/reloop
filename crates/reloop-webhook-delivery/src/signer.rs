//! Webhook signatures, a port of `packages/webhook-delivery/src/signer.ts`.
//!
//! `Reloop-Signature: t=<unix seconds>,v1=<hex>` where the hex is
//! `HMAC-SHA256(secret, "<t>.<raw body>")`. The secret string, `whsec_`
//! prefix included, is the HMAC key as UTF-8 bytes. Customers verify with
//! this exact recipe, so it must never change.

use ring::hmac;

use crate::constants::{
	HEADER_ID, HEADER_SIGNATURE, HEADER_TIMESTAMP, WEBHOOK_USER_AGENT, is_reserved_header,
};

/// Default `verify_webhook_signature` tolerance: 5 minutes.
pub const DEFAULT_TOLERANCE_SECONDS: i64 = 300;

fn key(secret: &str) -> hmac::Key {
	hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes())
}

fn signed_payload(raw_body: &str, timestamp_seconds: i64) -> Vec<u8> {
	let mut payload = Vec::with_capacity(raw_body.len() + 12);
	payload.extend_from_slice(timestamp_seconds.to_string().as_bytes());
	payload.push(b'.');
	payload.extend_from_slice(raw_body.as_bytes());
	payload
}

/// `signWebhookBody`: hex HMAC-SHA256 of `"{timestamp}.{raw_body}"`.
pub fn sign_webhook_body(secret: &str, raw_body: &str, timestamp_seconds: i64) -> String {
	let tag = hmac::sign(&key(secret), &signed_payload(raw_body, timestamp_seconds));
	hex::encode(tag.as_ref())
}

/// `formatSignatureHeader`: `t=<timestamp>,v1=<hex>`.
pub fn format_signature_header(timestamp_seconds: i64, signature_hex: &str) -> String {
	format!("t={timestamp_seconds},v1={signature_hex}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSignature {
	pub timestamp: i64,
	pub v1: String,
}

/// `parseSignatureHeader`: reads `t` and `v1` from a header; the last of
/// each wins and unknown parts are ignored.
///
/// `t` must be an integer. The TS version runs it through `Number()`, which
/// also takes `1.7e9`, `0x10` or an empty string; we never send those.
pub fn parse_signature_header(header: &str) -> Option<ParsedSignature> {
	let mut timestamp = None;
	let mut v1 = None;
	for part in header.split(',').map(str::trim) {
		let Some((name, value)) = part.split_once('=') else {
			continue;
		};
		match name {
			"t" => timestamp = Some(value.trim().parse::<i64>().ok()),
			"v1" => v1 = Some(value),
			_ => {}
		}
	}
	let timestamp = timestamp??;
	let v1 = v1.filter(|v| !v.is_empty())?;
	Some(ParsedSignature {
		timestamp,
		v1: v1.to_string(),
	})
}

/// `verifyWebhookSignature`: true when the header's timestamp is within
/// `tolerance_seconds` of `now_seconds` and its `v1` is the HMAC of the
/// body. The comparison is constant-time.
pub fn verify_webhook_signature(
	secret: &str,
	raw_body: &str,
	signature_header: &str,
	tolerance_seconds: i64,
	now_seconds: i64,
) -> bool {
	let Some(parsed) = parse_signature_header(signature_header) else {
		return false;
	};
	if now_seconds.abs_diff(parsed.timestamp) > tolerance_seconds.unsigned_abs() {
		return false;
	}
	let Ok(tag) = hex::decode(&parsed.v1) else {
		return false;
	};
	hmac::verify(
		&key(secret),
		&signed_payload(raw_body, parsed.timestamp),
		&tag,
	)
	.is_ok()
}

/// `buildDeliveryHeaders`: the headers of a delivery, in sending order.
/// Custom headers come after `Content-Type` and `User-Agent`, minus the
/// reserved names (compared without case), so a customer cannot override
/// the signature or content type; the three `Reloop-*` headers come last.
pub fn build_delivery_headers(
	event_id: &str,
	timestamp_seconds: i64,
	signature_hex: &str,
	custom_headers: Option<&[(String, String)]>,
) -> Vec<(String, String)> {
	let mut headers = vec![
		("Content-Type".to_string(), "application/json".to_string()),
		("User-Agent".to_string(), WEBHOOK_USER_AGENT.to_string()),
	];
	for (name, value) in custom_headers.unwrap_or_default() {
		if is_reserved_header(name) {
			continue;
		}
		// Like assigning onto the TS object: a repeated name keeps its first
		// position and takes the last value.
		match headers.iter_mut().find(|(existing, _)| existing == name) {
			Some(slot) => slot.1 = value.clone(),
			None => headers.push((name.clone(), value.clone())),
		}
	}
	headers.push((HEADER_ID.to_string(), event_id.to_string()));
	headers.push((HEADER_TIMESTAMP.to_string(), timestamp_seconds.to_string()));
	headers.push((
		HEADER_SIGNATURE.to_string(),
		format_signature_header(timestamp_seconds, signature_hex),
	));
	headers
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Signatures computed by the TS `signWebhookBody`.
	#[test]
	fn golden_vectors_from_the_ts_signer() {
		let body = r#"{"id":"whev_1","type":"email.sent","created_at":"2026-01-01T00:00:00.000Z","data":{}}"#;
		assert_eq!(
			sign_webhook_body("whsec_test_secret", body, 1_700_000_000),
			"7730e58b5938ca1dde862ea5636faa62e0fdb138eefdd340898e5c372e1b413a"
		);
		assert_eq!(
			sign_webhook_body("whsec_abc", r#"{"hello":"world"}"#, 1_700_000_000),
			"18e44fd2f7f626fe6046c95d9fbad41f218d975e8543979f927da14399cb7224"
		);
		assert_eq!(
			sign_webhook_body("whsec_ünïcode", r#"{"emoji":"😀"}"#, 1_784_700_000),
			"013a6c733b0fe6bd3bdbf9ff0acfaf7733415381476516547ef52e33aee5a2b1"
		);
	}

	#[test]
	fn signature_depends_on_the_timestamp() {
		let sig = sign_webhook_body("whsec_test_secret", "{}", 1_700_000_000);
		assert_eq!(sig.len(), 64);
		assert_ne!(
			sig,
			sign_webhook_body("whsec_test_secret", "{}", 1_700_000_001)
		);
	}

	#[test]
	fn verify_accepts_valid_and_rejects_wrong_secret_or_expired() {
		let ts = 1_700_000_000;
		let header = format_signature_header(ts, &sign_webhook_body("whsec_abc", "{}", ts));
		assert!(verify_webhook_signature(
			"whsec_abc",
			"{}",
			&header,
			300,
			ts + 10
		));
		assert!(!verify_webhook_signature("whsec_b", "{}", &header, 300, ts));
		assert!(!verify_webhook_signature(
			"whsec_abc",
			"{}",
			&header,
			300,
			ts + 10_000
		));
		assert!(!verify_webhook_signature(
			"whsec_abc",
			"{} ",
			&header,
			300,
			ts
		));
		assert!(!verify_webhook_signature(
			"whsec_abc",
			"{}",
			"t=1,v1=zz",
			300,
			1
		));
		assert!(!verify_webhook_signature(
			"whsec_abc",
			"{}",
			"garbage",
			300,
			ts
		));
	}

	#[test]
	fn parses_headers_like_ts() {
		assert_eq!(
			parse_signature_header(" t=123 , v1=abc,x=1"),
			Some(ParsedSignature {
				timestamp: 123,
				v1: "abc".into()
			})
		);
		assert_eq!(parse_signature_header("v1=abc"), None);
		assert_eq!(parse_signature_header("t=1"), None);
		assert_eq!(parse_signature_header("t=x,v1=abc"), None);
		assert_eq!(parse_signature_header("=1,t=2,v1=c").unwrap().timestamp, 2);
	}

	/// Same order and values as the TS `buildDeliveryHeaders` output.
	#[test]
	fn reserved_headers_cannot_be_overridden() {
		let custom: Vec<(String, String)> = [
			("Reloop-Signature", "forged"),
			("Content-Type", "text/plain"),
			("X-Custom", "ok"),
			("AUTHORIZATION", "x"),
			("reloop-id", "y"),
			("Host", "evil"),
		]
		.into_iter()
		.map(|(k, v)| (k.to_string(), v.to_string()))
		.collect();
		let headers = build_delivery_headers("whev_1", 123, "abc", Some(&custom));
		let expected = [
			("Content-Type", "application/json"),
			("User-Agent", "Reloop-Webhooks/1.0"),
			("X-Custom", "ok"),
			("Reloop-Id", "whev_1"),
			("Reloop-Timestamp", "123"),
			("Reloop-Signature", "t=123,v1=abc"),
		];
		let actual: Vec<(&str, &str)> = headers
			.iter()
			.map(|(k, v)| (k.as_str(), v.as_str()))
			.collect();
		assert_eq!(actual, expected);
	}
}
