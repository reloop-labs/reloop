//! Request extractors that fail with this service's `ApiError` JSON instead
//! of axum's plain-text rejections, and the `limit`/`offset` rules.
//!
//! - [`JsonBody<T>`]: invalid JSON is 400 `Malformed request body`; JSON that
//!   does not fit `T` is 422 with a JSON-pointer path (`/status`).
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

/// The largest `limit` the admin lists accept (`t.Numeric({ maximum: 200 })`).
pub const MAX_LIMIT: i64 = 200;
/// `limit` when absent.
pub const DEFAULT_LIMIT: i64 = 50;
/// Deepest `offset` accepted (RUST.md security checklist: deep offsets scan
/// every earlier row). Use a narrower filter to reach older rows.
pub const MAX_OFFSET: i64 = 10_000;

fn field_error(path: impl Into<String>, message: impl Into<String>) -> ApiFieldError {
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
			Err(ApiError::validation(
				"request body",
				vec![field_error(path, message)],
			))
		}
	}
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
		ApiError::validation(
			"query string",
			vec![field_error(
				pointer(&error.path().to_string()),
				error.inner().to_string(),
			)],
		)
	})
}

/// A validated `limit` / `offset` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
	pub limit: i64,
	pub offset: i64,
}

/// `limit` (1..=`max_limit`, default `default_limit`) and `offset`
/// (0..=[`MAX_OFFSET`], default 0), 422 otherwise as TypeBox did.
pub fn page(
	limit: Option<i64>,
	offset: Option<i64>,
	default_limit: i64,
	max_limit: i64,
) -> Result<Page, ApiError> {
	let limit = limit.unwrap_or(default_limit);
	let offset = offset.unwrap_or(0);
	let mut errors = Vec::new();
	if !(1..=max_limit).contains(&limit) {
		errors.push(field_error(
			"/limit",
			format!("must be between 1 and {max_limit}"),
		));
	}
	if offset < 0 {
		errors.push(field_error("/offset", "must be 0 or more"));
	} else if offset > MAX_OFFSET {
		errors.push(field_error(
			"/offset",
			format!("may not exceed {MAX_OFFSET}; narrow the search instead"),
		));
	}
	if errors.is_empty() {
		Ok(Page { limit, offset })
	} else {
		Err(ApiError::validation("query string", errors))
	}
}

/// [`page`] with the admin defaults (50, at most 200).
pub fn default_page(limit: Option<i64>, offset: Option<i64>) -> Result<Page, ApiError> {
	page(limit, offset, DEFAULT_LIMIT, MAX_LIMIT)
}

/// Longest search term matched against unindexed text (`to_emails::text`,
/// several columns at once): RUST.md's security checklist bounds those.
pub const MAX_QUERY_LENGTH: usize = 200;

/// 422 at `/q` when `q` is longer than [`MAX_QUERY_LENGTH`] characters.
pub fn check_query_length(q: &str) -> Result<(), ApiError> {
	if q.chars().count() <= MAX_QUERY_LENGTH {
		return Ok(());
	}
	Err(ApiError::validation(
		"query string",
		vec![field_error(
			"/q",
			format!("must be at most {MAX_QUERY_LENGTH} characters"),
		)],
	))
}

/// A string's length as TypeBox's `minLength`/`maxLength` (and JavaScript's
/// `.length`) count it: UTF-16 code units, so an emoji counts as 2.
pub fn js_len(value: &str) -> usize {
	value.encode_utf16().count()
}

/// Escapes `%`, `_` and `\` for a `LIKE`/`ILIKE` pattern used with
/// `ESCAPE '\'` (RUST.md security checklist). Wrap the result in `%..%`.
pub fn escape_like(term: &str) -> String {
	let mut out = String::with_capacity(term.len());
	for c in term.chars() {
		if matches!(c, '%' | '_' | '\\') {
			out.push('\\');
		}
		out.push(c);
	}
	out
}

/// `%term%` for `ILIKE .. ESCAPE '\'`, from a trimmed search term (the
/// lists TS trimmed: users, suspects, suppressions, startup applications,
/// search and support).
pub fn contains_pattern(term: &str) -> String {
	contains_pattern_untrimmed(term.trim())
}

/// `%term%` for `ILIKE .. ESCAPE '\'` with the term as sent, spaces
/// included: domains, inbound, sending IPs and organizations, where TS did
/// not trim `q`.
pub fn contains_pattern_untrimmed(term: &str) -> String {
	format!("%{}%", escape_like(term))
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
	fn pages() {
		assert_eq!(
			default_page(None, None).unwrap(),
			Page {
				limit: 50,
				offset: 0
			}
		);
		assert!(default_page(Some(0), None).is_err());
		assert!(default_page(Some(201), None).is_err());
		assert!(default_page(Some(200), Some(-1)).is_err());
		assert!(default_page(Some(200), Some(MAX_OFFSET + 1)).is_err());
		assert!(default_page(Some(200), Some(MAX_OFFSET)).is_ok());
	}

	#[test]
	fn like_patterns_are_escaped() {
		assert_eq!(contains_pattern(" 50%_off\\ "), "%50\\%\\_off\\\\%");
		assert_eq!(contains_pattern_untrimmed(" acme"), "% acme%");
		assert_eq!(contains_pattern_untrimmed("5%"), "%5\\%%");
		assert_eq!(pointer("a.b[0]"), "/a/b/0");
		assert_eq!(pointer("."), "");
	}
}
