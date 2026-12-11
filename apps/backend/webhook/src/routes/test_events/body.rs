//! JSON request bodies for the test-event and listen routes: malformed JSON
//! is a 400, a body that does not match the schema a 422 whose `errors`
//! point at the field (`/event`, `/payload`), as in `api-key`.

use reloop_service::{ApiError, error::ApiFieldError};
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Request bodies above this are refused before parsing (the routes also
/// set it as their body limit).
pub const MAX_BODY_BYTES: usize = 512 * 1024;

pub fn invalid(path: &str, message: impl Into<String>) -> ApiError {
	invalid_in("body", path, message)
}

/// [`invalid`] for another part of the request (`"query"`).
pub fn invalid_in(on: &str, path: &str, message: impl Into<String>) -> ApiError {
	ApiError::validation(
		on,
		vec![ApiFieldError {
			path: path.into(),
			message: message.into(),
		}],
	)
}

pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
	let value: Value = serde_json::from_slice(bytes).map_err(|_| ApiError::malformed_body())?;
	// Checked first: serde would also build a struct from a JSON array.
	if !value.is_object() {
		return Err(invalid("/", "expected a JSON object"));
	}
	serde_path_to_error::deserialize(value).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		// serde reports a missing field at its parent; point at the field.
		if let Some(field) = message
			.strip_prefix("missing field `")
			.and_then(|rest| rest.split('`').next())
		{
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		invalid(&path, message)
	})
}

fn json_pointer(path: &serde_path_to_error::Path) -> String {
	use serde_path_to_error::Segment;

	let pointer: String = path
		.iter()
		.map(|segment| match segment {
			Segment::Seq { index } => format!("/{index}"),
			Segment::Map { key } => format!("/{key}"),
			Segment::Enum { variant } => format!("/{variant}"),
			Segment::Unknown => String::new(),
		})
		.collect();
	if pointer.is_empty() {
		"/".into()
	} else {
		pointer
	}
}

/// Length in UTF-16 units, as TypeBox's `maxLength` counts.
pub fn utf16_len(text: &str) -> usize {
	text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;

	use super::*;

	#[derive(Debug, Deserialize)]
	#[serde(rename_all = "camelCase")]
	#[allow(dead_code)]
	struct Body {
		webhook_id: String,
		count: u8,
	}

	#[test]
	fn malformed_is_400_and_schema_mismatches_are_422_at_the_field() {
		assert_eq!(parse::<Body>(b"{").unwrap_err().status, 400);
		assert_eq!(parse::<Body>(b"").unwrap_err().status, 400);
		let err = parse::<Body>(b"[]").unwrap_err();
		assert_eq!(err.status, 422);
		assert_eq!(err.body.errors.as_ref().unwrap()[0].path, "/");
		let err = parse::<Body>(br#"{"count": 1}"#).unwrap_err();
		assert_eq!(err.body.errors.as_ref().unwrap()[0].path, "/webhookId");
		let err = parse::<Body>(br#"{"webhookId": "a", "count": "x"}"#).unwrap_err();
		assert_eq!(err.body.errors.as_ref().unwrap()[0].path, "/count");
		assert!(parse::<Body>(br#"{"webhookId": "a", "count": 1}"#).is_ok());
	}
}
