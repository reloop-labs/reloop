//! Cursor encoding for keyset pagination over `(created_at, id)`, a port of
//! `encodeCursor` / `decodeCursor` in `packages/db/src/pagination.ts`.
//!
//! A cursor is base64url (unpadded, like `Buffer.toString("base64url")`) of
//! `{"t": "<ISO-8601 ms Z>", "i": "<id>"}`, so cursors issued by a Bun
//! service keep working after the service moves to Rust and vice versa.
//! Timestamps carry millisecond precision because a JS `Date` does; queries
//! must compare `date_trunc('milliseconds', created_at)` for the same reason.

use base64::{
	Engine, alphabet,
	engine::{
		DecodePaddingMode,
		general_purpose::{GeneralPurpose, NO_PAD},
	},
};
use chrono::{DateTime, NaiveDateTime, SecondsFormat, SubsecRound};
use serde::{Deserialize, Serialize};

use crate::ApiError;

/// Encodes unpadded; decodes padded or not and tolerates non-zero trailing
/// bits, matching Node's lenient base64url decoder.
const CURSOR_BASE64: GeneralPurpose = GeneralPurpose::new(
	&alphabet::URL_SAFE,
	NO_PAD
		.with_decode_padding_mode(DecodePaddingMode::Indifferent)
		.with_decode_allow_trailing_bits(true),
);

/// The last row of the previous page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorPosition {
	/// UTC, truncated to milliseconds.
	pub created_at: NaiveDateTime,
	pub id: String,
}

#[derive(Serialize)]
struct CursorPayloadOut<'a> {
	t: String,
	i: &'a str,
}

#[derive(Deserialize)]
struct CursorPayloadIn {
	t: Option<String>,
	i: Option<String>,
}

fn invalid_cursor() -> ApiError {
	ApiError::new(400, "Invalid cursor")
		.why("The cursor is malformed or was not returned by this endpoint's nextCursor.")
		.fix("Pass the nextCursor value from the previous response unchanged, or omit cursor to start from the first page.")
}

/// `created_at` is UTC wall time (a `timestamp` column); it is written like
/// `Date.toISOString()`, truncated to milliseconds.
pub fn encode_cursor(created_at: NaiveDateTime, id: &str) -> String {
	let payload = CursorPayloadOut {
		t: created_at
			.and_utc()
			.to_rfc3339_opts(SecondsFormat::Millis, true),
		i: id,
	};
	// Serializing a struct of two strings cannot fail.
	let json = serde_json::to_vec(&payload).unwrap_or_default();
	CURSOR_BASE64.encode(json)
}

/// Parses the timestamps `new Date(...)` accepts for cursors: RFC 3339 with
/// any offset, or a zone-less date-time read as UTC (services run in UTC).
fn parse_timestamp(value: &str) -> Option<NaiveDateTime> {
	if let Ok(at) = DateTime::parse_from_rfc3339(value) {
		return Some(at.naive_utc());
	}
	NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").ok()
}

/// 400 "Invalid cursor" for anything [`encode_cursor`] (or the TypeScript
/// `encodeCursor`) did not produce.
pub fn decode_cursor(value: &str) -> Result<CursorPosition, ApiError> {
	let bytes = CURSOR_BASE64
		.decode(value.trim())
		.map_err(|_| invalid_cursor())?;
	let payload: CursorPayloadIn = serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
	let id = payload
		.i
		.filter(|id| !id.is_empty())
		.ok_or_else(invalid_cursor)?;
	let created_at = payload
		.t
		.as_deref()
		.and_then(parse_timestamp)
		.ok_or_else(invalid_cursor)?
		.trunc_subsecs(3);
	Ok(CursorPosition { created_at, id })
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;

	fn at(micros: u32) -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 3, 4)
			.unwrap()
			.and_hms_micro_opt(5, 6, 7, micros)
			.unwrap()
	}

	#[test]
	fn round_trips_with_millisecond_precision() {
		let cursor = encode_cursor(at(123_456), "ak_123");
		assert!(!cursor.contains('='));
		let decoded = decode_cursor(&cursor).unwrap();
		assert_eq!(decoded.id, "ak_123");
		assert_eq!(decoded.created_at, at(123_000));
	}

	/// Produced by the TypeScript implementation:
	/// `encodeCursor({ createdAt: new Date("2026-03-04T05:06:07.123Z"), id: "ak_123" })`.
	const TS_CURSOR: &str = "eyJ0IjoiMjAyNi0wMy0wNFQwNTowNjowNy4xMjNaIiwiaSI6ImFrXzEyMyJ9";

	#[test]
	fn matches_the_typescript_encoding() {
		assert_eq!(encode_cursor(at(123_456), "ak_123"), TS_CURSOR);
		assert_eq!(
			decode_cursor(TS_CURSOR).unwrap(),
			CursorPosition {
				created_at: at(123_000),
				id: "ak_123".into()
			}
		);
	}

	#[test]
	fn accepts_padding_and_offsets() {
		let padded = format!("{TS_CURSOR}{}", "=".repeat((4 - TS_CURSOR.len() % 4) % 4));
		assert_eq!(decode_cursor(&padded).unwrap().id, "ak_123");
		let offset = CURSOR_BASE64.encode(r#"{"t":"2026-03-04T07:06:07.123+02:00","i":"x"}"#);
		assert_eq!(decode_cursor(&offset).unwrap().created_at, at(123_000));
	}

	#[test]
	fn rejects_garbage_with_400() {
		for bad in [
			"",
			"not base64!",
			&CURSOR_BASE64.encode("null"),
			&CURSOR_BASE64.encode(r#"{"t":"2026-03-04T05:06:07.123Z"}"#),
			&CURSOR_BASE64.encode(r#"{"t":"2026-03-04T05:06:07.123Z","i":""}"#),
			&CURSOR_BASE64.encode(r#"{"t":"yesterday","i":"x"}"#),
		] {
			let error = decode_cursor(bad).unwrap_err();
			assert_eq!(error.status.as_u16(), 400, "{bad}");
			assert_eq!(error.body.message, "Invalid cursor");
		}
	}
}
