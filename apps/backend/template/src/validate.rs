//! Request validation: JSON bodies, the list query and path ids.
//!
//! Bodies are deserialized into the typed structs in `models.rs`, then
//! explicit checks cover what types cannot say (lengths, the slug pattern).
//! Any problem is a 422 whose `errors` point at the field with a JSON pointer
//! such as `/name`. Business rules (a blank name after trimming, a taken
//! slug) stay in the handlers, as 400/409s with the TS messages.
//!
//! The TS schemas left `content`, `renderedHtml`, `description` and the test
//! variables unbounded (porting plan §5.9); they are capped here, far above
//! what the editor produces.

use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};

use crate::{
	config::{DEFAULT_PAGE_SIZE, MAX_OFFSET, MAX_PAGE_SIZE},
	errors,
	models::{
		CreateTemplateBody, CreateVersionBody, TemplateVariable, TestTemplateBody,
		UpdateTemplateBody,
	},
	slug::{TEMPLATE_SLUG_MAX_LENGTH, is_valid_template_slug},
};

/// `name`, `from_email`, `reply_to`: `varchar(255)`.
pub const SHORT_TEXT_MAX: usize = 255;
/// `subject`: `varchar(500)`; also the version `description` limit.
pub const SUBJECT_MAX: usize = 500;
/// `description` and `preview_text` (`text` columns).
pub const LONG_TEXT_MAX: usize = 10_000;
/// Serialized size of the editor document.
pub const CONTENT_JSON_MAX_BYTES: usize = 5_000_000;
/// Composed HTML (`renderedHtml`, the test send's `html`).
pub const HTML_MAX: usize = 5_000_000;
pub const VARIABLES_MAX: usize = 500;
/// RFC 5321 path limit, for the test recipient.
pub const TEST_TO_MAX: usize = 320;
pub const TEST_VARIABLES_MAX: usize = 200;
pub const TEST_VARIABLE_VALUE_MAX: usize = 10_000;
pub const CURSOR_MAX_LENGTH: usize = 512;
pub const ID_MAX_LENGTH: usize = 255;
/// Body limit for routes that carry content and HTML; the rest keep axum's
/// 2 MB default.
pub const LARGE_BODY_LIMIT: usize = 16 * 1024 * 1024;

/// Problems found so far, reported together as one 422.
#[derive(Default)]
struct Problems(Vec<ApiFieldError>);

impl Problems {
	fn add(&mut self, path: impl Into<String>, message: impl Into<String>) {
		self.0.push(ApiFieldError {
			path: path.into(),
			message: message.into(),
		});
	}

	fn into_result<T>(self, on: &str, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation(on, self.0))
		}
	}

	fn max(&mut self, path: &str, value: Option<&str>, max: usize) {
		if value.is_some_and(|value| length(value) > max) {
			self.add(path, format!("must be at most {max} characters"));
		}
	}

	fn name(&mut self, name: &str) {
		if !(1..=SHORT_TEXT_MAX).contains(&length(name)) {
			self.add("/name", format!("must be 1 to {SHORT_TEXT_MAX} characters"));
		}
	}

	fn slug(&mut self, slug: Option<&str>) {
		if slug.is_some_and(|slug| !is_valid_template_slug(slug)) {
			self.add(
				"/slug",
				format!(
					"must be lowercase letters, digits and single dashes, at most {TEMPLATE_SLUG_MAX_LENGTH} characters"
				),
			);
		}
	}

	fn content(&mut self, content: Option<&[Value]>) {
		let Some(content) = content else { return };
		let size = serde_json::to_vec(content).map_or(usize::MAX, |bytes| bytes.len());
		if size > CONTENT_JSON_MAX_BYTES {
			self.add(
				"/content",
				format!("must be at most {CONTENT_JSON_MAX_BYTES} bytes of JSON"),
			);
		}
	}

	fn variables(&mut self, variables: Option<&[TemplateVariable]>) {
		let Some(variables) = variables else { return };
		if variables.len() > VARIABLES_MAX {
			self.add(
				"/variables",
				format!("must have at most {VARIABLES_MAX} items"),
			);
			return;
		}
		for (index, variable) in variables.iter().enumerate() {
			self.max(
				&format!("/variables/{index}/name"),
				Some(&variable.name),
				SHORT_TEXT_MAX,
			);
			self.max(
				&format!("/variables/{index}/defaultValue"),
				variable.default_value.as_deref(),
				TEST_VARIABLE_VALUE_MAX,
			);
		}
	}
}

/// Lengths in UTF-16 units, as TypeBox and the dashboard count them.
pub fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

/// `POST /v1/create`. `body` is `None` when the request had no JSON body.
pub fn create_body(body: Option<&Value>) -> Result<CreateTemplateBody, ApiError> {
	let body: CreateTemplateBody = deserialize(body)?;
	let mut p = Problems::default();
	p.name(&body.name);
	p.slug(body.slug.as_deref());
	p.max("/description", body.description.as_deref(), LONG_TEXT_MAX);
	p.max("/subject", body.subject.as_deref(), SUBJECT_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/replyTo", body.reply_to.as_deref(), SHORT_TEXT_MAX);
	p.content(body.content.as_deref());
	p.into_result("body", body)
}

/// `PUT /v1/{id}`.
pub fn update_body(body: Option<&Value>) -> Result<UpdateTemplateBody, ApiError> {
	let body: UpdateTemplateBody = deserialize(body)?;
	let mut p = Problems::default();
	if let Some(name) = &body.name {
		p.name(name);
	}
	p.slug(body.slug.as_deref());
	p.max("/description", body.description.as_deref(), LONG_TEXT_MAX);
	p.max("/subject", body.subject.as_deref(), SUBJECT_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/replyTo", body.reply_to.as_deref(), SHORT_TEXT_MAX);
	p.max("/previewText", body.preview_text.as_deref(), LONG_TEXT_MAX);
	p.max("/renderedHtml", body.rendered_html.as_deref(), HTML_MAX);
	p.content(body.content.as_deref());
	p.variables(body.variables.as_deref());
	p.into_result("body", body)
}

/// `POST /v1/{id}/versions`.
pub fn version_body(body: Option<&Value>) -> Result<CreateVersionBody, ApiError> {
	let body: CreateVersionBody = deserialize(body)?;
	let mut p = Problems::default();
	p.max("/subject", body.subject.as_deref(), SUBJECT_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/replyTo", body.reply_to.as_deref(), SHORT_TEXT_MAX);
	p.max("/previewText", body.preview_text.as_deref(), LONG_TEXT_MAX);
	p.max("/description", body.description.as_deref(), SUBJECT_MAX);
	p.max("/name", body.name.as_deref(), SHORT_TEXT_MAX);
	p.max("/renderedHtml", body.rendered_html.as_deref(), HTML_MAX);
	p.content(Some(&body.content));
	p.variables(body.variables.as_deref());
	p.into_result("body", body)
}

/// `POST /v1/{id}/test`.
pub fn test_body(body: Option<&Value>) -> Result<TestTemplateBody, ApiError> {
	let body: TestTemplateBody = deserialize(body)?;
	let mut p = Problems::default();
	if body.to.is_empty() {
		p.add("/to", "must not be empty");
	}
	p.max("/to", Some(&body.to), TEST_TO_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/subject", body.subject.as_deref(), LONG_TEXT_MAX);
	p.max("/html", body.html.as_deref(), HTML_MAX);
	if let Some(variables) = &body.variables {
		test_variables(&mut p, variables);
	}
	p.into_result("body", body)
}

fn test_variables(p: &mut Problems, variables: &Map<String, Value>) {
	if variables.len() > TEST_VARIABLES_MAX {
		p.add(
			"/variables",
			format!("must have at most {TEST_VARIABLES_MAX} entries"),
		);
		return;
	}
	for (key, value) in variables {
		let size = match value {
			Value::String(s) => length(s),
			other => other.to_string().len(),
		};
		if size > TEST_VARIABLE_VALUE_MAX || length(key) > SHORT_TEXT_MAX {
			p.add(
				format!("/variables/{}", pointer_escape(key)),
				format!("must be at most {TEST_VARIABLE_VALUE_MAX} characters"),
			);
		}
	}
}

/// RFC 6901 escaping of one pointer segment.
fn pointer_escape(segment: &str) -> String {
	segment.replace('~', "~0").replace('/', "~1")
}

/// A path id (`{id}`, `{versionId}`). It is echoed into error messages, so
/// it is bounded and may not hold control characters.
pub fn path_id(name: &str, id: &str) -> Result<(), ApiError> {
	let mut p = Problems::default();
	let path = format!("/{name}");
	p.max(&path, Some(id), ID_MAX_LENGTH);
	if id.chars().any(char::is_control) {
		p.add(&path, "must not contain control characters");
	}
	p.into_result("path", ())
}

/// The raw `GET /v1/list` query string.
#[derive(Debug, Default, Deserialize)]
pub struct ListParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListQuery {
	/// `None` when absent or empty (`cursor ? ... : null` in TS).
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
}

/// `page` and `limit` as the TS controller used them: `page` below 1 is 1
/// and `limit` above 100 is 100. Non-numbers (a 500 there) and a `limit`
/// below 1 are 422s here, and so is `page × limit` past [`MAX_OFFSET`].
pub fn list_query(params: ListParams) -> Result<ListQuery, ApiError> {
	let mut p = Problems::default();
	let page = whole_number(&mut p, "/page", params.page.as_deref(), 1).max(1);
	let limit = whole_number(&mut p, "/limit", params.limit.as_deref(), DEFAULT_PAGE_SIZE);
	if limit < 1 {
		p.add("/limit", format!("must be from 1 to {MAX_PAGE_SIZE}"));
	}
	p.max("/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	let query = p.into_result(
		"query",
		ListQuery {
			cursor: params.cursor.filter(|c| !c.is_empty()),
			page,
			limit: limit.clamp(1, MAX_PAGE_SIZE),
		},
	)?;
	if query.cursor.is_none() && (query.page - 1).saturating_mul(query.limit) > MAX_OFFSET {
		return Err(errors::page_too_deep(MAX_OFFSET));
	}
	Ok(query)
}

/// A whole number, or `default` when absent or empty (`page ? Number(page)
/// : 1`).
fn whole_number(p: &mut Problems, path: &str, raw: Option<&str>, default: i64) -> i64 {
	let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
		return default;
	};
	match raw
		.trim()
		.parse::<f64>()
		.ok()
		.filter(|n| n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15)
	{
		Some(n) => n as i64,
		None => {
			p.add(path, "must be a whole number");
			default
		}
	}
}

/// Deserializes a JSON body, reporting the first type error at its path.
fn deserialize<T: DeserializeOwned>(body: Option<&Value>) -> Result<T, ApiError> {
	let Some(body) = body.filter(|body| body.is_object()) else {
		return Err(invalid_body("/", "expected a JSON object"));
	};
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		if let Some(field) = missing_field(&message) {
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		invalid_body(&path, &message)
	})
}

fn invalid_body(path: &str, message: &str) -> ApiError {
	let mut p = Problems::default();
	p.add(path, message);
	ApiError::validation("body", p.0)
}

fn json_pointer(path: &serde_path_to_error::Path) -> String {
	use serde_path_to_error::Segment;

	let pointer: String = path
		.iter()
		.map(|segment| match segment {
			Segment::Seq { index } => format!("/{index}"),
			Segment::Map { key } => format!("/{}", pointer_escape(key)),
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

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn paths(error: &ApiError) -> Vec<String> {
		error
			.body
			.errors
			.as_ref()
			.unwrap()
			.iter()
			.map(|e| e.path.clone())
			.collect()
	}

	#[test]
	fn create_needs_a_name_and_a_valid_slug() {
		let error = create_body(Some(&json!({}))).unwrap_err();
		assert_eq!(error.status, 422);
		assert_eq!(paths(&error), ["/name"]);

		let error = create_body(Some(&json!({ "name": "", "slug": "Bad Slug" }))).unwrap_err();
		assert_eq!(paths(&error), ["/name", "/slug"]);

		let body = create_body(Some(
			&json!({ "name": "Welcome", "slug": "welcome-email", "content": [{ "type": "p" }] }),
		))
		.unwrap();
		assert_eq!(body.slug.as_deref(), Some("welcome-email"));
		assert_eq!(body.content.unwrap().len(), 1);

		assert_eq!(create_body(None).unwrap_err().status, 422);
		let error = create_body(Some(&json!({ "name": "x", "content": {} }))).unwrap_err();
		assert_eq!(paths(&error), ["/content"]);
	}

	#[test]
	fn names_are_counted_in_utf16_units() {
		assert!(create_body(Some(&json!({ "name": "é".repeat(255) }))).is_ok());
		let emoji = "😀".repeat(128); // 256 UTF-16 units
		assert!(create_body(Some(&json!({ "name": emoji }))).is_err());
	}

	#[test]
	fn update_checks_variables_and_status() {
		let body = update_body(Some(&json!({
			"variables": [{ "name": "a", "type": "number", "defaultValue": "1" }],
			"status": "published",
		})))
		.unwrap();
		assert_eq!(body.variables.unwrap()[0].name, "a");

		let error = update_body(Some(&json!({ "status": "deleted" }))).unwrap_err();
		assert_eq!(paths(&error), ["/status"]);
		let error = update_body(Some(&json!({
			"variables": [{ "name": "a", "type": "date", "defaultValue": null }],
		})))
		.unwrap_err();
		assert_eq!(paths(&error), ["/variables/0/type"]);
	}

	#[test]
	fn versions_need_content() {
		let error = version_body(Some(&json!({ "name": "v1" }))).unwrap_err();
		assert_eq!(paths(&error), ["/content"]);
		let error = version_body(Some(
			&json!({ "content": [], "description": "x".repeat(501) }),
		))
		.unwrap_err();
		assert_eq!(paths(&error), ["/description"]);
	}

	#[test]
	fn test_sends_need_a_recipient_and_bounded_variables() {
		let error = test_body(Some(&json!({ "to": "" }))).unwrap_err();
		assert_eq!(paths(&error), ["/to"]);
		let error = test_body(Some(
			&json!({ "to": "a@b.test", "variables": { "a/b": "x".repeat(10_001) } }),
		))
		.unwrap_err();
		assert_eq!(paths(&error), ["/variables/a~1b"]);
		let body = test_body(Some(&json!({ "to": "a@b.test", "variables": { "n": 1 } }))).unwrap();
		assert_eq!(body.variables.unwrap()["n"], 1);
	}

	#[test]
	fn list_query_clamps_like_ts_and_refuses_the_rest() {
		let q = |page: Option<&str>, limit: Option<&str>, cursor: Option<&str>| {
			list_query(ListParams {
				page: page.map(Into::into),
				limit: limit.map(Into::into),
				cursor: cursor.map(Into::into),
			})
		};
		assert_eq!(
			q(None, None, None).unwrap(),
			ListQuery {
				cursor: None,
				page: 1,
				limit: 10
			}
		);
		let clamped = q(Some("-3"), Some("500"), Some("")).unwrap();
		assert_eq!(
			(clamped.page, clamped.limit, clamped.cursor),
			(1, 100, None)
		);
		assert_eq!(q(Some("abc"), None, None).unwrap_err().status, 422);
		assert_eq!(q(None, Some("0"), None).unwrap_err().status, 422);
		assert_eq!(q(Some("1.5"), None, None).unwrap_err().status, 422);
		let deep = q(Some("1002"), Some("10"), None).unwrap_err();
		assert_eq!(paths(&deep), ["/cursor"]);
		// A cursor ignores the page.
		assert!(q(Some("1002"), Some("10"), Some("c")).is_ok());
	}

	#[test]
	fn path_ids_are_bounded() {
		assert!(path_id("id", "tmpl_abc").is_ok());
		assert_eq!(path_id("id", &"x".repeat(256)).unwrap_err().status, 422);
		assert_eq!(path_id("versionId", "a\nb").unwrap_err().status, 422);
	}
}
