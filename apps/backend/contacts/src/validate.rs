//! Shared request validation: JSON bodies into typed structs, emails, ids
//! and offset pagination. Route modules add their own field checks on top.
//!
//! Every problem is a 422 whose `errors` point at the field with a JSON
//! pointer (`/email`, `/channels/0/channelId`). TypeBox wording is not part
//! of the contract; status, message and paths are.

use reloop_service::{ApiError, email_address, error::ApiFieldError};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::errors;

/// `maxLength` of emails, names and other `varchar(255)` columns.
pub const MAX_TEXT_LENGTH: usize = 255;
/// Ids in paths and bodies (cuid2 ids are ~30 characters).
pub const MAX_ID_LENGTH: usize = 255;
/// `cursorQuery.cursor.maxLength`.
pub const MAX_CURSOR_LENGTH: usize = 512;
/// `limit` maximum on every list.
pub const MAX_PAGE_SIZE: i64 = 100;
/// Rows reachable with `page` (`page × limit`); deeper reads use `cursor`.
pub const MAX_OFFSET: i64 = 10_000;

/// Problems found so far, reported together as one 422.
#[derive(Debug, Default)]
pub struct Problems(pub Vec<ApiFieldError>);

impl Problems {
	pub fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
		self.0.push(ApiFieldError {
			path: path.into(),
			message: message.into(),
		});
	}

	pub fn is_empty(&self) -> bool {
		self.0.is_empty()
	}

	/// `on` names what was invalid in the error's `why` ("body", "query").
	pub fn into_result<T>(self, on: &str, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation(on, self.0))
		}
	}
}

/// `String#length` (UTF-16 units), what TypeBox's `maxLength` counted.
pub fn length(text: &str) -> usize {
	email_address::js_length(text)
}

/// A JSON object body into `T`. `None` (no or unparsable body) and
/// non-objects are a 422 at `/`; a wrong field is a 422 at its pointer.
pub fn body<T: DeserializeOwned>(body: Option<&Value>) -> Result<T, ApiError> {
	// Checked first: serde would also build a struct from a JSON array.
	let Some(body) = body.filter(|body| body.is_object()) else {
		return Err(single("body", "/", "expected a JSON object"));
	};
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		// serde reports a missing field at its parent object; point at the
		// field itself so `{}` is reported at `/email`, not `/`.
		if let Some(field) = missing_field(&message) {
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		single("body", &path, &message)
	})
}

fn single(on: &str, path: &str, message: &str) -> ApiError {
	let mut problems = Problems::default();
	problems.add(path, message);
	ApiError::validation(on, problems.0)
}

fn json_pointer(path: &serde_path_to_error::Path) -> String {
	use serde_path_to_error::Segment;

	let pointer: String = path
		.iter()
		.map(|segment| match segment {
			Segment::Seq { index } => format!("/{index}"),
			Segment::Map { key } => format!("/{}", key.replace('~', "~0").replace('/', "~1")),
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

fn missing_field(message: &str) -> Option<&str> {
	message.strip_prefix("missing field `")?.split('`').next()
}

/// The models' email rule: the loose pattern and at most 255 characters.
/// Checks the value as sent; store [`email_address::normalize`]d.
pub fn check_email(problems: &mut Problems, path: &str, email: &str) {
	if length(email) > MAX_TEXT_LENGTH {
		problems.add(
			path,
			format!("must be at most {MAX_TEXT_LENGTH} characters"),
		);
	} else if !email_address::is_valid(email) {
		problems.add(path, "must be an email address");
	}
}

pub fn check_max_length(problems: &mut Problems, path: &str, text: &str, max: usize) {
	if length(text) > max {
		problems.add(path, format!("must be at most {max} characters"));
	}
}

/// An id from the path: non-empty and bounded, so it is never a huge bind.
pub fn path_id(name: &str, id: &str) -> Result<(), ApiError> {
	if id.is_empty() || id.len() > MAX_ID_LENGTH {
		return Err(single("path", &format!("/{name}"), "invalid id"));
	}
	Ok(())
}

/// `page` / `limit` of an offset-paginated list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paging {
	pub page: i64,
	pub limit: i64,
}

impl Paging {
	pub fn offset(&self) -> i64 {
		(self.page - 1) * self.limit
	}

	/// Parses the raw query values (`None` when absent). `page ≥ 1`,
	/// `1 ≤ limit ≤ 100`, and `page × limit` at most [`MAX_OFFSET`] (a 422
	/// pointing at `cursor` beyond that).
	pub fn parse(
		page: Option<&str>,
		limit: Option<&str>,
		default_limit: i64,
	) -> Result<Self, ApiError> {
		let mut problems = Problems::default();
		let page = parse_int(&mut problems, "/page", page, 1, 1, i64::MAX);
		let limit = parse_int(
			&mut problems,
			"/limit",
			limit,
			default_limit,
			1,
			MAX_PAGE_SIZE,
		);
		let paging = problems.into_result("query", Self { page, limit })?;
		if paging.page.saturating_mul(paging.limit) > MAX_OFFSET {
			return Err(errors::offset_too_deep());
		}
		Ok(paging)
	}
}

fn parse_int(
	problems: &mut Problems,
	path: &str,
	raw: Option<&str>,
	default: i64,
	min: i64,
	max: i64,
) -> i64 {
	let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
		return default;
	};
	match raw.parse::<i64>() {
		Ok(n) if (min..=max).contains(&n) => n,
		Ok(_) if max == i64::MAX => {
			problems.add(path, format!("must be at least {min}"));
			default
		}
		Ok(_) => {
			problems.add(path, format!("must be between {min} and {max}"));
			default
		}
		Err(_) => {
			problems.add(path, "must be an integer");
			default
		}
	}
}

/// A `cursor` query value: bounded before it is decoded.
pub fn cursor(
	raw: Option<&str>,
) -> Result<Option<reloop_service::pagination::CursorPosition>, ApiError> {
	match raw.filter(|c| !c.is_empty()) {
		None => Ok(None),
		Some(c) if c.len() > MAX_CURSOR_LENGTH => Err(single(
			"query",
			"/cursor",
			&format!("must be at most {MAX_CURSOR_LENGTH} characters"),
		)),
		Some(c) => reloop_service::pagination::decode_cursor(c).map(Some),
	}
}

/// `ILIKE` input with `%`, `_` and `\` escaped; use with `ESCAPE '\'`.
pub fn escape_like(text: &str) -> String {
	text.replace('\\', r"\\")
		.replace('%', r"\%")
		.replace('_', r"\_")
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;
	use serde_json::json;

	use super::*;

	#[derive(Debug, Deserialize)]
	#[serde(rename_all = "camelCase")]
	#[allow(dead_code)]
	struct Body {
		email: String,
		channels: Option<Vec<Channel>>,
	}

	#[derive(Debug, Deserialize)]
	#[serde(rename_all = "camelCase")]
	#[allow(dead_code)]
	struct Channel {
		channel_id: String,
	}

	fn paths(error: ApiError) -> Vec<String> {
		assert_eq!(error.status.as_u16(), 422);
		error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn body_errors_point_at_the_field() {
		assert_eq!(paths(body::<Body>(None).unwrap_err()), ["/"]);
		assert_eq!(paths(body::<Body>(Some(&json!([1]))).unwrap_err()), ["/"]);
		assert_eq!(
			paths(body::<Body>(Some(&json!({}))).unwrap_err()),
			["/email"]
		);
		assert_eq!(
			paths(
				body::<Body>(Some(
					&json!({ "email": "a@b.c", "channels": [{ "channelId": 5 }] })
				))
				.unwrap_err()
			),
			["/channels/0/channelId"]
		);
		assert!(body::<Body>(Some(&json!({ "email": "a@b.c", "extra": 1 }))).is_ok());
	}

	#[test]
	fn emails_are_checked_as_sent() {
		let mut problems = Problems::default();
		check_email(&mut problems, "/email", "Bob@Example.com");
		assert!(problems.is_empty());
		check_email(&mut problems, "/email", "not an email");
		check_email(
			&mut problems,
			"/email",
			&format!("{}@b.co", "a".repeat(252)),
		);
		assert_eq!(problems.0.len(), 2);
	}

	#[test]
	fn paging_bounds_and_offset_cap() {
		assert_eq!(
			Paging::parse(None, None, 100).unwrap(),
			Paging {
				page: 1,
				limit: 100
			}
		);
		let p = Paging::parse(Some("3"), Some("20"), 100).unwrap();
		assert_eq!(p.offset(), 40);
		assert_eq!(
			paths(Paging::parse(Some("0"), Some("101"), 100).unwrap_err()),
			["/page", "/limit"]
		);
		assert_eq!(
			paths(Paging::parse(Some("x"), None, 100).unwrap_err()),
			["/page"]
		);
		assert!(Paging::parse(Some("100"), Some("100"), 100).is_ok());
		let deep = Paging::parse(Some("101"), Some("100"), 100).unwrap_err();
		assert_eq!(deep.status.as_u16(), 422);
		assert_eq!(deep.body.message, "Page is too deep");
		assert!(Paging::parse(Some(&i64::MAX.to_string()), Some("100"), 100).is_err());
	}

	#[test]
	fn ids_and_cursors_are_bounded() {
		assert!(path_id("contact_id", "con_abc").is_ok());
		assert!(path_id("contact_id", "").is_err());
		assert!(path_id("contact_id", &"x".repeat(256)).is_err());
		assert_eq!(cursor(None).unwrap(), None);
		assert!(cursor(Some(&"x".repeat(513))).is_err());
	}

	#[test]
	fn like_wildcards_are_escaped() {
		assert_eq!(escape_like(r"100%_off\"), r"100\%\_off\\");
	}
}
