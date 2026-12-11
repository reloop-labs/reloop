//! Request input for the content and domain tools (spam check, blocklist,
//! BIMI, domain age and reputation), as Elysia validated it against the
//! TypeBox `body` / `query` schemas: a JSON object body (any content type;
//! the field types are what matters), string fields with UTF-16 length
//! limits, a 400 for unparseable JSON and a 422 for schema mismatches.

use std::collections::HashMap;

use axum::{
	body::Bytes,
	extract::{Query, rejection::QueryRejection},
};
use reloop_service::{ApiError, ApiResult, error::ApiFieldError};
use serde_json::{Map, Value};

use super::js::len16;

/// The request's fields, from the JSON body or the query string.
pub struct Input {
	fields: Map<String, Value>,
	/// `"body"` or `"query"`, for the 422's `why`.
	on: &'static str,
}

/// `POST` bodies: a JSON object. A missing body is a 422 (TypeBox
/// "Expected object"), broken JSON a 400.
pub fn body(bytes: &Bytes) -> ApiResult<Input> {
	if bytes.iter().all(u8::is_ascii_whitespace) {
		return Err(invalid("body", "", "Expected object"));
	}
	match serde_json::from_slice::<Value>(bytes) {
		Ok(Value::Object(fields)) => Ok(Input { fields, on: "body" }),
		Ok(_) => Err(invalid("body", "", "Expected object")),
		Err(_) => Err(ApiError::malformed_body()),
	}
}

/// `GET` query strings. A repeated key keeps its last value.
pub fn query(query: Result<Query<HashMap<String, String>>, QueryRejection>) -> ApiResult<Input> {
	let Query(pairs) = query.map_err(|_| invalid("query", "", "Invalid query string"))?;
	Ok(Input {
		fields: pairs
			.into_iter()
			.map(|(key, value)| (key, Value::String(value)))
			.collect(),
		on: "query",
	})
}

fn invalid(on: &str, field: &str, message: impl Into<String>) -> ApiError {
	ApiError::validation(
		on,
		vec![ApiFieldError {
			path: format!("/{field}"),
			message: message.into(),
		}],
	)
}

impl Input {
	/// `t.Optional(t.String({ minLength, maxLength }))`.
	pub fn optional(&self, name: &str, min: usize, max: usize) -> ApiResult<Option<String>> {
		match self.fields.get(name) {
			None => Ok(None),
			Some(Value::String(value)) => {
				let length = len16(value);
				if length < min {
					Err(invalid(
						self.on,
						name,
						format!("Expected string length greater or equal to {min}"),
					))
				} else if length > max {
					Err(invalid(
						self.on,
						name,
						format!("Expected string length less or equal to {max}"),
					))
				} else {
					Ok(Some(value.clone()))
				}
			}
			Some(_) => Err(invalid(self.on, name, "Expected string")),
		}
	}

	/// `t.String({ minLength, maxLength })`.
	pub fn required(&self, name: &str, min: usize, max: usize) -> ApiResult<String> {
		self.optional(name, min, max)?
			.ok_or_else(|| invalid(self.on, name, "Expected required property"))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn status(result: ApiResult<Input>) -> u16 {
		result.err().map_or(200, |e| e.status.as_u16())
	}

	#[test]
	fn bodies_must_be_json_objects() {
		assert_eq!(status(body(&Bytes::from_static(b""))), 422);
		assert_eq!(status(body(&Bytes::from_static(b"[1]"))), 422);
		assert_eq!(status(body(&Bytes::from_static(b"{bad"))), 400);
		let input = body(&Bytes::from_static(br#"{"a":"x","n":1}"#)).unwrap();
		assert_eq!(input.required("a", 1, 5).unwrap(), "x");
		assert_eq!(input.optional("b", 0, 5).unwrap(), None);
		assert_eq!(input.required("b", 0, 5).unwrap_err().status.as_u16(), 422);
		assert_eq!(input.optional("n", 0, 5).unwrap_err().status.as_u16(), 422);
		assert_eq!(input.required("a", 2, 5).unwrap_err().status.as_u16(), 422);
	}

	#[test]
	fn lengths_count_utf16_units() {
		let input = body(&Bytes::from(r#"{"a":"😀😀"}"#)).unwrap();
		assert!(input.optional("a", 0, 4).is_ok());
		assert!(input.optional("a", 0, 3).is_err());
	}
}
