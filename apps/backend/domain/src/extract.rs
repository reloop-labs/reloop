//! Request extractors that fail with this service's `ApiError` JSON instead
//! of axum's plain-text rejections (copied from `admin/src/extract.rs`).
//!
//! - [`JsonBody<T>`]: invalid JSON is 400 `Malformed request body`; JSON that
//!   does not fit `T` is 422 with a JSON-pointer path (`/status`).
//! - [`QueryParams<T>`]: a query string that does not fit `T` (e.g.
//!   `limit=abc`) is 422 with the parameter name as the path (`/limit`).
//!
//! Put the auth extractor before these, so an unauthenticated request is
//! refused before its body is read.

use std::sync::LazyLock;

use axum::{
	body::Bytes,
	extract::{FromRequest, FromRequestParts, Request, rejection::BytesRejection},
	http::request::Parts,
};
use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

pub fn field_error(path: impl Into<String>, message: impl Into<String>) -> ApiFieldError {
	ApiFieldError {
		path: path.into(),
		message: message.into(),
	}
}

/// A body over [`crate::app::MAX_BODY_BYTES`] is 413 (Bun refused it
/// before Elysia ran); any other read failure is 400 `Malformed request body`.
pub fn body_rejection(rejection: BytesRejection) -> ApiError {
	if rejection.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
		return payload_too_large();
	}
	ApiError::malformed_body()
}

/// 413 for a request body over [`crate::app::MAX_BODY_BYTES`].
pub fn payload_too_large() -> ApiError {
	ApiError::new(413, "Payload Too Large")
		.why("The request body is larger than the service accepts (128 MB).")
		.fix("Send a smaller request body.")
}

/// What Elysia's default body parser made of a request body.
///
/// Elysia picks the parser from the raw `Content-Type` header (parameters
/// included): its 13th character `j` is JSON (`application/json`, also
/// `application/javascript`), `x` is `parseQuery` (urlencoded), `o` an
/// `ArrayBuffer`, `r` multipart; otherwise a type starting with `t` is read
/// as text. Anything else (`application/vnd.api+json`, no header, no body)
/// leaves the body `undefined`.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedBody {
	/// `undefined`: no body, no or an unknown content type.
	Undefined,
	/// What the parser produced (JSON value, text as a string, a form as an
	/// object of strings).
	Value(Value),
}

impl ParsedBody {
	/// The body as the audit hook recorded it (`null` when undefined).
	pub fn to_value(&self) -> Value {
		match self {
			Self::Undefined => Value::Null,
			Self::Value(value) => value.clone(),
		}
	}
}

/// Elysia's parse step. `optional` is `body: t.Optional(..)`: a JSON parse
/// failure then leaves the body undefined instead of 400.
pub fn parse_body(
	content_type: Option<&str>,
	bytes: &[u8],
	optional: bool,
) -> Result<ParsedBody, ApiError> {
	// `if(c.request.body)`: Bun has no body stream for an empty body.
	let Some(content_type) = content_type.filter(|_| !bytes.is_empty()) else {
		return Ok(ParsedBody::Undefined);
	};
	let units: Vec<u16> = content_type.encode_utf16().take(13).collect();
	match units.get(12).copied() {
		Some(0x6a) => match serde_json::from_slice::<Value>(bytes) {
			// `request.json()` also accepts a leading BOM-free document only.
			Ok(value) => Ok(ParsedBody::Value(value)),
			Err(_) if optional => Ok(ParsedBody::Undefined),
			Err(_) => Err(ApiError::malformed_body()),
		},
		Some(0x78) => Ok(ParsedBody::Value(Value::Object(parse_query_string(
			&String::from_utf8_lossy(bytes),
			true,
		)))),
		// An `ArrayBuffer` / `FormData` object: no readable properties here.
		Some(0x6f) | Some(0x72) => Ok(ParsedBody::Value(Value::Object(Map::new()))),
		_ if units.first() == Some(&0x74) => Ok(ParsedBody::Value(Value::String(
			String::from_utf8_lossy(bytes).into_owned(),
		))),
		_ => Ok(ParsedBody::Undefined),
	}
}

/// TypeBox's check of a parsed body against an object schema `T`:
/// `undefined` and `null` fail with `/` "Expected object" (unless the
/// schema has defaults, `defaults`, which Elysia applied to an empty
/// object first); any other non-object value (array, string, number) is
/// checked like an object without properties.
pub fn body_as<T: DeserializeOwned>(body: &ParsedBody, defaults: bool) -> Result<T, ApiError> {
	let value = match body {
		ParsedBody::Value(Value::Object(map)) => Value::Object(map.clone()),
		ParsedBody::Undefined | ParsedBody::Value(Value::Null) if !defaults => {
			return Err(ApiError::validation(
				"body",
				vec![field_error("/", "Expected object")],
			));
		}
		_ => Value::Object(Map::new()),
	};
	from_value(value)
}

/// `T` from a JSON value; a mismatch is 422 with a JSON-pointer path.
fn from_value<T: DeserializeOwned>(value: Value) -> Result<T, ApiError> {
	serde_path_to_error::deserialize(value).map_err(|error| {
		let (path, message) = describe(
			pointer(&error.path().to_string()),
			&error.inner().to_string(),
		);
		ApiError::validation("body", vec![field_error(root(path), message)])
	})
}

/// TypeBox reports the root as `/` (`e.path || "/"`).
fn root(path: String) -> String {
	if path.is_empty() { "/".into() } else { path }
}

/// The request's `Content-Type` header, as Elysia read it (raw).
fn content_type(request: &Request) -> Option<String> {
	request
		.headers()
		.get(axum::http::header::CONTENT_TYPE)
		.and_then(|value| value.to_str().ok())
		.map(str::to_string)
}

async fn read_body<S: Send + Sync>(
	request: Request,
	state: &S,
	optional: bool,
) -> Result<ParsedBody, ApiError> {
	let content_type = content_type(&request);
	let bytes = Bytes::from_request(request, state)
		.await
		.map_err(body_rejection)?;
	parse_body(content_type.as_deref(), &bytes, optional)
}

/// A body parsed as Elysia did, not yet validated (for handlers that act
/// on a refused body, e.g. to audit it).
pub struct ElysiaBody(pub ParsedBody);

impl<S: Send + Sync> FromRequest<S> for ElysiaBody {
	type Rejection = ApiError;

	async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
		read_body(request, state, false).await.map(Self)
	}
}

/// A required object body (`body: t.Object(..)`) deserialized into `T`.
pub struct JsonBody<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for JsonBody<T> {
	type Rejection = ApiError;

	async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
		let body = read_body(request, state, false).await?;
		body_as(&body, false).map(Self)
	}
}

/// An optional body (`body: t.Optional(t.Object(..))`): a body that fails
/// to parse, or is not an object, is `None`; an object must fit `T`.
pub struct OptionalJsonBody<T>(pub Option<T>);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for OptionalJsonBody<T> {
	type Rejection = ApiError;

	async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
		match read_body(request, state, true).await? {
			ParsedBody::Value(Value::Object(map)) => {
				from_value(Value::Object(map)).map(|v| Self(Some(v)))
			}
			_ => Ok(Self(None)),
		}
	}
}

/// A required object body as `T` plus the body as parsed, for audited
/// routes: the audit entry records the body as sent
/// (`requestDetails.requestBody`).
pub struct AuditedJson<T>(pub T, pub Value);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for AuditedJson<T> {
	type Rejection = ApiError;

	async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
		let body = read_body(request, state, false).await?;
		let value = body_as(&body, false)?;
		Ok(Self(value, body.to_value()))
	}
}

/// A validated object body as Elysia's normalization left it for the
/// route's hooks: the schema's properties only, in schema order (unknown
/// keys dropped).
pub fn clean_to_schema(body: &Value, keys: &[&str]) -> Value {
	let Value::Object(map) = body else {
		return body.clone();
	};
	Value::Object(
		keys.iter()
			.filter_map(|key| {
				map.get(*key)
					.map(|value| ((*key).to_string(), value.clone()))
			})
			.collect(),
	)
}

/// A JSON request body (`Content-Type: application/json`) checked against
/// a required object schema, for tests.
#[cfg(test)]
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiError> {
	body_as(&parse_body(Some("application/json"), bytes, false)?, false)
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

/// Elysia's query parsers (`parseQueryFromURL` for the URL, `parseQuery`
/// for urlencoded bodies): pairs split on `&` and the first `=`, `+` read as
/// a space and `%XX` decoded (a value that fails to decode is kept as is),
/// a pair without `=` has the value `""`. A repeated key keeps its last
/// value in the URL (no query field is an array), and becomes an array of
/// every value in a body.
pub fn parse_query_string(input: &str, repeated_as_array: bool) -> Map<String, Value> {
	let mut out = Map::new();
	for pair in input.split('&') {
		let (key, value) = match pair.find('=') {
			Some(at) => (&pair[..at], Some(&pair[at + 1..])),
			None => (pair, None),
		};
		if value.is_none() && key.is_empty() {
			continue;
		}
		let key = decode_component(key);
		let value = Value::String(value.map(decode_component).unwrap_or_default());
		match out.get_mut(&key) {
			Some(Value::Array(items)) if repeated_as_array => items.push(value),
			Some(current) if repeated_as_array => {
				let first = current.take();
				*current = Value::Array(vec![first, value]);
			}
			_ => {
				out.insert(key, value);
			}
		}
	}
	out
}

/// `+` as a space, then `fast-decode-uri-component` (`decode(x) || x`).
fn decode_component(raw: &str) -> String {
	let spaced = raw.replace('+', " ");
	if !spaced.contains('%') {
		return spaced;
	}
	match percent_encoding::percent_decode_str(&spaced).decode_utf8() {
		Ok(decoded) if valid_escapes(&spaced) && !decoded.is_empty() => decoded.into_owned(),
		_ => spaced,
	}
}

/// Every `%` starts a two-digit hex escape (else decoding fails in JS).
fn valid_escapes(raw: &str) -> bool {
	let bytes = raw.as_bytes();
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%' {
			if !(bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
				&& bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit))
			{
				return false;
			}
			i += 3;
		} else {
			i += 1;
		}
	}
	true
}

/// The query string as Elysia parsed it, deserialized into `T` (every
/// value a string).
pub struct QueryParams<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for QueryParams<T> {
	type Rejection = ApiError;

	async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
		parse_query(parts.uri.query().unwrap_or_default()).map(Self)
	}
}

/// [`QueryParams`]'s parsing.
pub fn parse_query<T: DeserializeOwned>(query: &str) -> Result<T, ApiError> {
	let value = Value::Object(parse_query_string(query, false));
	serde_path_to_error::deserialize(value).map_err(|error| {
		let (path, message) = describe(
			pointer(&error.path().to_string()),
			&error.inner().to_string(),
		);
		ApiError::validation("query", vec![field_error(root(path), message)])
	})
}

/// JavaScript's `Number(value)` (`+value`) for a string: surrounding white
/// space ignored, `""` is 0, `Infinity`, `0x`/`0o`/`0b` integers and decimal
/// literals; anything else is NaN.
pub fn js_to_number(value: &str) -> f64 {
	let trimmed = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
	if trimmed.is_empty() {
		return 0.0;
	}
	match trimmed {
		"Infinity" | "+Infinity" => return f64::INFINITY,
		"-Infinity" => return f64::NEG_INFINITY,
		_ => {}
	}
	let radix = match trimmed.get(..2) {
		Some("0x" | "0X") => Some(16),
		Some("0o" | "0O") => Some(8),
		Some("0b" | "0B") => Some(2),
		_ => None,
	};
	if let Some(radix) = radix {
		let digits = &trimmed[2..];
		if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
			return f64::NAN;
		}
		return digits.chars().fold(0.0, |acc, c| {
			acc * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
		});
	}
	if DECIMAL_LITERAL.is_match(trimmed) {
		trimmed.parse().unwrap_or(f64::NAN)
	} else {
		f64::NAN
	}
}

static DECIMAL_LITERAL: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$").expect("decimal literal")
});

/// Elysia's `t.Numeric` string check (`format: "numeric"`): a non-empty
/// string whose `+value` is not NaN.
pub fn is_numeric(value: &str) -> bool {
	!value.is_empty() && !js_to_number(value).is_nan()
}

/// A string's length as TypeBox's `minLength`/`maxLength` (and JavaScript's
/// `.length`) count it: UTF-16 code units, so an emoji counts as 2.
pub fn js_len(value: &str) -> usize {
	value.encode_utf16().count()
}

/// Elysia's `format: "email"` pattern (`elysia/dist/type-system/format`),
/// case insensitive. TypeBox's `t.String({ format: "email" })`.
pub static EMAIL_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)^[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*@(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$",
	)
	.expect("email format")
});

/// Elysia's email format check.
pub fn is_email_format(value: &str) -> bool {
	EMAIL_FORMAT.is_match(value)
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;

	use super::*;

	/// Bodies over axum's 2 MB default reach the handler (Bun allowed 128
	/// MiB); over the limit is 413, not 400 `Malformed request body`.
	#[tokio::test]
	async fn body_limit_is_buns_and_over_it_is_413() {
		use axum::{
			Router,
			body::Body,
			extract::DefaultBodyLimit,
			http::{Request, StatusCode},
			routing::post,
		};
		use tower::ServiceExt;

		async fn handler(JsonBody(body): JsonBody<serde_json::Value>) -> String {
			body["raw"].as_str().unwrap_or_default().len().to_string()
		}
		let send = |limit: usize, size: usize| {
			let app = Router::new()
				.route("/", post(handler))
				.layer(DefaultBodyLimit::max(limit));
			let body = format!("{{\"raw\":\"{}\"}}", "a".repeat(size));
			app.oneshot(
				Request::post("/")
					.header("content-type", "application/json")
					.body(Body::from(body))
					.unwrap(),
			)
		};
		let ok = send(crate::app::MAX_BODY_BYTES, 4 * 1024 * 1024)
			.await
			.unwrap();
		assert_eq!(ok.status(), StatusCode::OK);
		let too_large = send(1024, 4096).await.unwrap();
		assert_eq!(too_large.status(), StatusCode::PAYLOAD_TOO_LARGE);
	}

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
		limit: Option<String>,
		q: Option<String>,
	}

	#[derive(Debug, Deserialize)]
	#[allow(dead_code)]
	struct Strict {
		status: Option<Status>,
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
		assert_eq!(q.limit.as_deref(), Some("20"));
		assert_eq!(q.q.as_deref(), Some("a b"));
		let empty: Query = parse_query("").unwrap();
		assert_eq!(empty.limit, None);
		let bad = parse_query::<Strict>("status=gone").unwrap_err();
		assert_eq!(bad.status, 422);
		assert_eq!(bad.body.errors.as_ref().unwrap()[0].path, "/status");
		assert_eq!(
			bad.body.why.as_deref(),
			Some("The query did not match the schema for this endpoint.")
		);
	}

	#[test]
	fn elysia_body_parsing() {
		let parse = |content_type: Option<&str>, body: &str| {
			parse_body(content_type, body.as_bytes(), false)
		};
		let json = Some("application/json");
		// No body, no or an unknown content type: undefined.
		assert_eq!(parse(json, "").unwrap(), ParsedBody::Undefined);
		assert_eq!(parse(None, "{}").unwrap(), ParsedBody::Undefined);
		assert_eq!(
			parse(Some("application/vnd.api+json"), "{}").unwrap(),
			ParsedBody::Undefined
		);
		// JSON by the 13th character, parameters included.
		assert_eq!(
			parse(Some("application/json; charset=utf-8"), r#"{"a":1}"#).unwrap(),
			ParsedBody::Value(serde_json::json!({"a": 1}))
		);
		assert_eq!(parse(json, "  ").unwrap_err().status, 400);
		assert_eq!(
			parse_body(json, b"{x", true).unwrap(),
			ParsedBody::Undefined
		);
		// Text and urlencoded.
		assert_eq!(
			parse(Some("text/plain"), "hi").unwrap(),
			ParsedBody::Value(Value::String("hi".into()))
		);
		assert_eq!(
			parse(Some("application/x-www-form-urlencoded"), "a=1&b=x+y&a=2").unwrap(),
			ParsedBody::Value(serde_json::json!({"a": ["1", "2"], "b": "x y"}))
		);

		#[derive(Debug, Deserialize)]
		#[allow(dead_code)]
		struct Body {
			email: String,
		}
		#[derive(Debug, Deserialize)]
		#[allow(dead_code)]
		struct AllOptional {
			email: Option<String>,
		}
		// undefined / null fail the object check at `/`.
		for body in [ParsedBody::Undefined, ParsedBody::Value(Value::Null)] {
			let error = body_as::<AllOptional>(&body, false).unwrap_err();
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/");
			// Unless the schema had defaults.
			let error = body_as::<Body>(&body, true).unwrap_err();
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/email");
		}
		// Other non-objects are objects without properties.
		let text = ParsedBody::Value(Value::String("x".into()));
		assert!(body_as::<AllOptional>(&text, false).is_ok());
		let error = body_as::<Body>(&text, false).unwrap_err();
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/email");
		assert_eq!(
			error.body.why.as_deref(),
			Some("The body did not match the schema for this endpoint.")
		);
	}

	#[test]
	fn query_strings_parse_like_elysia() {
		let q = parse_query_string("limit=1&limit=2&q=a+b%20c&flag&bad=%zz&=x", false);
		assert_eq!(
			Value::Object(q),
			serde_json::json!({"limit": "2", "q": "a b c", "flag": "", "bad": "%zz", "": "x"})
		);
	}

	#[test]
	fn js_numbers() {
		assert_eq!(js_to_number(" 12 "), 12.0);
		assert_eq!(js_to_number("0x1f"), 31.0);
		assert_eq!(js_to_number("1e2"), 100.0);
		assert_eq!(js_to_number(""), 0.0);
		assert!(js_to_number("inf").is_nan());
		assert!(js_to_number("1,2").is_nan());
		assert!(is_numeric(" "));
		assert!(!is_numeric(""));
		assert!(!is_numeric("abc"));
	}

	#[test]
	fn cleaned_bodies_keep_schema_order() {
		let raw = serde_json::json!({"zzz": 1, "b": 2, "a": 1});
		assert_eq!(
			clean_to_schema(&raw, &["a", "b", "c"]).to_string(),
			r#"{"a":1,"b":2}"#
		);
	}

	#[test]
	fn lengths_and_pointers() {
		assert!(is_email_format("hello@example.com"));
		assert_eq!(js_len("a😀"), 3);
		assert_eq!(pointer("a.b[0]"), "/a/b/0");
		assert_eq!(pointer("."), "");
	}
}
