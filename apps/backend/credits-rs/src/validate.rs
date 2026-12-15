//! JSON request bodies.
//!
//! Handlers take the raw `Bytes` (after the auth extractor, so an
//! unauthenticated request never has its body read: deliberately, a request
//! that is both unauthenticated and has a bad body answers 401 where
//! Elysia, which validated the body before the auth `resolve`, answered
//! 422 or 400) and call [`json_body`],
//! which deserializes into the typed struct with `serde_path_to_error`.
//! Broken JSON is a 400 (`ApiError::malformed_body`), a field of the wrong
//! type or a missing one a 422 pointing at it (`/planId`). Rules types cannot
//! express (ranges, integer-ness of a `serde_json::Number`) are checked by
//! the handler afterwards.

use reloop_service::{ApiError, error::ApiFieldError};
use serde::de::DeserializeOwned;

/// `serde_path_to_error`'s path as a JSON pointer: `planId` → `/planId`,
/// `scope[0].email` → `/scope/0/email`.
fn pointer(path: &serde_path_to_error::Path) -> String {
	use serde_path_to_error::Segment;
	use std::fmt::Write;

	let mut out = String::new();
	for segment in path.iter() {
		// Writing to a String cannot fail.
		let _ = match segment {
			Segment::Seq { index } => write!(out, "/{index}"),
			Segment::Map { key } => write!(out, "/{key}"),
			Segment::Enum { variant } => write!(out, "/{variant}"),
			Segment::Unknown => Ok(()),
		};
	}
	out
}

/// The body as `T`. An empty body is parsed as `{}` (Elysia validated a
/// missing body as an empty object), so required fields report a 422.
pub fn json_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
	let bytes = if bytes.iter().all(u8::is_ascii_whitespace) {
		b"{}".as_slice()
	} else {
		bytes
	};
	let value: serde_json::Value =
		serde_json::from_slice(bytes).map_err(|_| ApiError::malformed_body())?;
	if !value.is_object() {
		return Err(field_error("", "Expected object"));
	}
	serde_path_to_error::deserialize(value).map_err(|error| {
		let path = pointer(error.path());
		let mut message = error.into_inner().to_string();
		// "missing field `x`" has no path of its own.
		if let Some(field) = message
			.strip_prefix("missing field `")
			.and_then(|rest| rest.strip_suffix('`'))
		{
			let at = format!("{path}/{field}");
			message = "Expected required property".to_string();
			return field_error(&at, &message);
		}
		field_error(&path, &message)
	})
}

/// One 422 on the body at `path` (a JSON pointer).
pub fn field_error(path: &str, message: &str) -> ApiError {
	ApiError::validation(
		"body",
		vec![ApiFieldError {
			path: path.to_string(),
			message: message.to_string(),
		}],
	)
}

/// A JSON number that is an integer (`3000`, `3000.0`), as `i64`.
pub fn integer(number: &serde_json::Number) -> Option<i64> {
	if let Some(n) = number.as_i64() {
		return Some(n);
	}
	let f = number.as_f64()?;
	(f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;

	use super::*;

	#[derive(Debug, Deserialize)]
	#[serde(rename_all = "camelCase")]
	struct Body {
		plan_id: String,
	}

	#[test]
	fn bodies_parse_or_point_at_the_field() {
		let ok: Body = json_body(br#"{"planId":"startup"}"#).unwrap();
		assert_eq!(ok.plan_id, "startup");
		let e = json_body::<Body>(br#"{"planId":5}"#).unwrap_err();
		assert_eq!(e.status.as_u16(), 422);
		assert_eq!(e.body.errors.as_ref().unwrap()[0].path, "/planId");
		let e = json_body::<Body>(b"").unwrap_err();
		assert_eq!(e.body.errors.as_ref().unwrap()[0].path, "/planId");
		assert_eq!(
			json_body::<Body>(b"{nope").unwrap_err().status.as_u16(),
			400
		);
		assert_eq!(json_body::<Body>(b"[]").unwrap_err().status.as_u16(), 422);
	}

	#[test]
	fn integers_accept_whole_floats_only() {
		let n = |s: &str| serde_json::from_str::<serde_json::Number>(s).unwrap();
		assert_eq!(integer(&n("3000")), Some(3000));
		assert_eq!(integer(&n("3000.0")), Some(3000));
		assert_eq!(integer(&n("-5")), Some(-5));
		assert_eq!(integer(&n("1.5")), None);
		assert_eq!(integer(&n("1e300")), None);
	}
}
