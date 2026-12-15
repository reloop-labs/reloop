//! Request extractors that fail with this service's `ApiError` JSON instead
//! of axum's plain-text rejections (copied from the admin port).
//!
//! - [`JsonBody<T>`]: invalid JSON is 400 `Malformed request body`; JSON that
//!   does not fit `T` is 422 with a JSON-pointer path (`/status`). No body
//!   at all is 422 at the root, as Elysia checked `undefined` against the
//!   route's `t.Object` schema.
//! - [`QueryParams<T>`]: a query string that does not fit `T` (e.g.
//!   `limit=abc`) is 422 with the parameter name as the path (`/limit`).
//!
//! Put the auth extractor before these, so an unauthenticated request is
//! refused before its body is read.

use axum::{
	body::Bytes,
	extract::{FromRequest, FromRequestParts, Request},
	http::request::Parts,
};
use reloop_service::{ApiError, error::ApiFieldError};
use serde::de::DeserializeOwned;

pub fn field_error(path: impl Into<String>, message: impl Into<String>) -> ApiFieldError {
	ApiFieldError {
		path: path.into(),
		message: message.into(),
	}
}

/// A JSON body deserialized into `T`.
pub struct JsonBody<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for JsonBody<T> {
	type Rejection = ApiError;

	async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
		let bytes = Bytes::from_request(request, state)
			.await
			.map_err(|_| ApiError::malformed_body())?;
		parse_json(&bytes).map(Self)
	}
}

/// [`JsonBody`]'s parsing, for tests and hand-rolled bodies.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
	if bytes.is_empty() {
		return Err(ApiError::validation(
			"body",
			vec![field_error("/", "Expected object")],
		));
	}
	let mut deserializer = serde_json::Deserializer::from_slice(bytes);
	match serde_path_to_error::deserialize(&mut deserializer) {
		Ok(value) => {
			deserializer.end().map_err(|_| ApiError::malformed_body())?;
			Ok(value)
		}
		Err(error) => {
			if matches!(
				error.inner().classify(),
				serde_json::error::Category::Syntax | serde_json::error::Category::Eof
			) {
				return Err(ApiError::malformed_body());
			}
			let (path, message) = describe(
				pointer(&error.path().to_string()),
				&error.inner().to_string(),
			);
			let mut errors = Vec::with_capacity(2);
			if let Some(missing) = missing_before::<T>(bytes, &path) {
				errors.push(field_error(
					format!("/{missing}"),
					"Expected required property",
				));
			}
			errors.push(field_error(path, message));
			Err(ApiError::validation("body", errors))
		}
	}
}

/// TypeBox checks an object's properties in schema order and reports every
/// failure, so a missing required property declared before the field serde
/// stopped at comes first (`{"email":5}` on `{domainId, email}` fails at
/// `/domainId`, then `/email`). serde reports missing fields only after the
/// rest of the object parsed, so look for one here: the first required field
/// of `T` (what an empty object is missing), when the body does not have it
/// and `T` declares it before the failing field.
fn missing_before<T: DeserializeOwned>(bytes: &[u8], failed_at: &str) -> Option<String> {
	let failed = failed_at.strip_prefix('/')?.split('/').next()?;
	let fields = struct_fields::<T>()?;
	let empty = serde_json::from_str::<T>("{}").err()?.to_string();
	let required = empty
		.strip_prefix("missing field `")
		.and_then(|rest| rest.split('`').next())?;
	if required == failed {
		return None;
	}
	let body: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(bytes).ok()?;
	if body.contains_key(required) {
		return None;
	}
	let at = |name: &str| fields.iter().position(|field| *field == name);
	(at(required)? < at(failed)?).then(|| required.to_string())
}

/// The field names a derived `Deserialize` struct declares, in order.
fn struct_fields<T: DeserializeOwned>() -> Option<&'static [&'static str]> {
	use std::cell::Cell;

	use serde::de::{self, Visitor};

	struct Probe<'a>(&'a Cell<Option<&'static [&'static str]>>);

	#[derive(Debug)]
	struct Stop;
	impl std::fmt::Display for Stop {
		fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
			f.write_str("probe")
		}
	}
	impl std::error::Error for Stop {}
	impl de::Error for Stop {
		fn custom<M: std::fmt::Display>(_: M) -> Self {
			Stop
		}
	}

	impl<'de> de::Deserializer<'de> for Probe<'_> {
		type Error = Stop;

		fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Stop> {
			Err(Stop)
		}

		fn deserialize_struct<V: Visitor<'de>>(
			self,
			_: &'static str,
			fields: &'static [&'static str],
			_: V,
		) -> Result<V::Value, Stop> {
			self.0.set(Some(fields));
			Err(Stop)
		}

		serde::forward_to_deserialize_any! {
			bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
			bytes byte_buf option unit unit_struct newtype_struct seq tuple
			tuple_struct map enum identifier ignored_any
		}
	}

	let fields = Cell::new(None);
	let _ = T::deserialize(Probe(&fields));
	fields.get()
}

/// serde's message without its " at line 1 column 17" position, and
/// "missing field `x`" reported at `/x` (serde gives it the parent's path).
fn describe(path: String, message: &str) -> (String, String) {
	let message = match message.rfind(" at line ") {
		Some(at) if message[at..].contains(" column ") => &message[..at],
		_ => message,
	};
	if let Some(field) = message
		.strip_prefix("missing field `")
		.and_then(|rest| rest.strip_suffix('`'))
	{
		return (
			format!("{path}/{field}"),
			"Expected required property".into(),
		);
	}
	// Elysia reports an error on the object itself at `/`.
	let path = if path.is_empty() {
		"/".to_string()
	} else {
		path
	};
	(path, message.to_string())
}

/// `serde_path_to_error`'s `a.b[0]` as a JSON pointer `/a/b/0`.
fn pointer(path: &str) -> String {
	if path == "." || path.is_empty() {
		return String::new();
	}
	let mut out = String::new();
	for segment in path.split('.') {
		for part in segment.split('[') {
			let part = part.trim_end_matches(']');
			if !part.is_empty() {
				out.push('/');
				out.push_str(part);
			}
		}
	}
	out
}

/// The query string deserialized into `T` (numbers parse from strings, like
/// TypeBox's `t.Numeric`).
pub struct QueryParams<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for QueryParams<T> {
	type Rejection = ApiError;

	async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
		parse_query(parts.uri.query().unwrap_or_default()).map(Self)
	}
}

/// [`QueryParams`]'s parsing.
pub fn parse_query<T: DeserializeOwned>(query: &str) -> Result<T, ApiError> {
	let deserializer =
		serde_urlencoded::Deserializer::new(form_urlencoded::parse(query.as_bytes()));
	serde_path_to_error::deserialize(deserializer).map_err(|error| {
		let (path, message) = describe(
			pointer(&error.path().to_string()),
			&error.inner().to_string(),
		);
		ApiError::validation("query", vec![field_error(path, message)])
	})
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;

	use super::*;

	#[test]
	fn validation_messages_name_the_field_without_positions() {
		#[derive(Debug, Deserialize)]
		#[allow(dead_code)]
		struct Body {
			reason: String,
			status: Option<Status>,
		}
		#[derive(Debug, Deserialize)]
		#[serde(rename_all = "lowercase")]
		enum Status {
			Open,
		}
		let missing = parse_json::<Body>(b"{}").unwrap_err();
		let error = &missing.body.errors.as_ref().unwrap()[0];
		assert_eq!(
			(error.path.as_str(), error.message.as_str()),
			("/reason", "Expected required property")
		);
		let variant = parse_json::<Body>(br#"{"reason":"x","status":"gone"}"#).unwrap_err();
		let error = &variant.body.errors.as_ref().unwrap()[0];
		assert_eq!(error.path, "/status");
		assert!(!error.message.contains("line"), "{}", error.message);
	}

	#[derive(Debug, Deserialize)]
	struct Body {
		status: Status,
	}

	#[derive(Debug, Deserialize, PartialEq)]
	#[serde(rename_all = "lowercase")]
	enum Status {
		Active,
	}

	#[derive(Debug, Deserialize)]
	struct Query {
		limit: Option<i64>,
		q: Option<String>,
	}

	#[test]
	fn json_errors() {
		let ok: Body = parse_json(br#"{"status":"active"}"#).unwrap();
		assert_eq!(ok.status, Status::Active);
		let bad = parse_json::<Body>(b"{").unwrap_err();
		assert_eq!(bad.status, 400);
		let invalid = parse_json::<Body>(br#"{"status":"gone"}"#).unwrap_err();
		assert_eq!(invalid.status, 422);
		assert_eq!(invalid.body.errors.as_ref().unwrap()[0].path, "/status");
	}

	#[test]
	fn query_errors() {
		let q: Query = parse_query("limit=20&q=a%20b").unwrap();
		assert_eq!(q.limit, Some(20));
		assert_eq!(q.q.as_deref(), Some("a b"));
		let empty: Query = parse_query("").unwrap();
		assert_eq!(empty.limit, None);
		let bad = parse_query::<Query>("limit=abc").unwrap_err();
		assert_eq!(bad.status, 422);
		assert_eq!(bad.body.errors.as_ref().unwrap()[0].path, "/limit");
	}

	#[test]
	fn a_missing_body_fails_the_object_schema() {
		#[derive(Debug, Deserialize)]
		struct Body {}
		let error = parse_json::<Body>(b"").unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/");
		assert_eq!(
			error.body.why.as_deref(),
			Some("The body did not match the schema for this endpoint.")
		);
		assert_eq!(parse_json::<Body>(b"{").unwrap_err().status.as_u16(), 400);
	}

	#[test]
	fn a_missing_query_field_is_reported_at_its_name() {
		#[derive(Debug, Deserialize)]
		#[allow(dead_code)]
		struct Notes {
			#[serde(rename = "threadId")]
			thread_id: String,
		}
		let error = parse_query::<Notes>("").unwrap_err();
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/threadId");
		assert_eq!(
			error.body.why.as_deref(),
			Some("The query did not match the schema for this endpoint.")
		);
	}

	#[test]
	fn a_missing_required_field_declared_first_is_reported_first() {
		#[derive(Debug, Deserialize)]
		#[allow(dead_code)]
		struct Create {
			#[serde(rename = "domainId")]
			domain_id: String,
			email: String,
			quota: Option<String>,
		}
		let paths = |body: &[u8]| -> Vec<String> {
			parse_json::<Create>(body)
				.unwrap_err()
				.body
				.errors
				.unwrap()
				.into_iter()
				.map(|e| e.path)
				.collect()
		};
		// As TypeBox: `/domainId` (missing) before `/email` (wrong type).
		assert_eq!(paths(br#"{"email":5}"#), ["/domainId", "/email"]);
		// Present, or declared after the failing field: serde's one error.
		assert_eq!(paths(br#"{"domainId":"d","email":5}"#), ["/email"]);
		assert_eq!(paths(br#"{"domainId":5}"#), ["/domainId"]);
		assert_eq!(paths(br#"{"quota":5}"#), ["/domainId", "/quota"]);
		assert_eq!(paths(b"[]"), ["/"]);
	}

	#[test]
	fn pointers_and_lengths() {
		assert_eq!(pointer("a.b[0]"), "/a/b/0");
		assert_eq!(pointer("."), "");
	}
}
