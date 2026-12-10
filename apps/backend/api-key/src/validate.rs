//! Request validation: JSON bodies, the `GET /v1` query and the key id in
//! paths.
//!
//! Bodies are deserialized into the typed structs in `models.rs`, then a few
//! explicit checks cover what types cannot say (lengths, counts). Any problem
//! is a 422 whose `errors` point at the field with a JSON pointer such as
//! `/name` or `/scope/0/email`.

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
	models::{CreateApiKeyBody, ScopeInput, UpdateApiKeyBody},
	scope::MAX_SCOPE_ENTRIES,
};

const NAME_MAX_LENGTH: usize = 255;
const SCOPE_EMAIL_MAX_LENGTH: usize = 255;
const CURSOR_MAX_LENGTH: usize = 512;
/// For the key id in paths and the `q` and `userId` filters.
const ID_MAX_LENGTH: usize = 255;
const DEFAULT_PAGE_SIZE: i64 = 10;
const MAX_PAGE_SIZE: i64 = 100;

static SORT_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^(name|prefix|lastUsed|status|createdAt):(asc|desc)(,(name|prefix|lastUsed|status|createdAt):(asc|desc))*$",
	)
	.unwrap()
});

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

	/// `on` names what was invalid in the error's `why` ("body", "query").
	fn into_result<T>(self, on: &str, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation(on, self.0))
		}
	}
}

/// Lengths are counted in UTF-16 units, as the dashboard's `maxLength` and
/// the TypeScript service counted them, so the same names fit everywhere.
fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

/// `POST /v1`. `body` is `None` when the request had no JSON body.
pub fn create_body(body: Option<&Value>) -> Result<CreateApiKeyBody, ApiError> {
	let body: CreateApiKeyBody = deserialize(body)?;
	let mut problems = Problems::default();
	check_name(&mut problems, &body.name);
	check_scope(&mut problems, body.scope.as_deref());
	problems.into_result("body", body)
}

/// `PATCH /v1/{api_key_id}`. Both fields are optional here; the handler
/// rejects a body with neither.
pub fn update_body(body: Option<&Value>) -> Result<UpdateApiKeyBody, ApiError> {
	let body: UpdateApiKeyBody = deserialize(body)?;
	let mut problems = Problems::default();
	if let Some(name) = &body.name {
		check_name(&mut problems, name);
	}
	check_scope(&mut problems, body.scope.as_deref());
	problems.into_result("body", body)
}

fn check_name(problems: &mut Problems, name: &str) {
	if !(1..=NAME_MAX_LENGTH).contains(&length(name)) {
		problems.add(
			"/name",
			format!("must be 1 to {NAME_MAX_LENGTH} characters"),
		);
	}
}

fn check_scope(problems: &mut Problems, scope: Option<&[ScopeInput]>) {
	let Some(scope) = scope else { return };
	if scope.len() > MAX_SCOPE_ENTRIES {
		problems.add(
			"/scope",
			format!("must have at most {MAX_SCOPE_ENTRIES} entries"),
		);
	}
	for (index, entry) in scope.iter().enumerate() {
		if entry
			.email
			.as_deref()
			.is_some_and(|email| length(email) > SCOPE_EMAIL_MAX_LENGTH)
		{
			problems.add(
				format!("/scope/{index}/email"),
				format!("must be at most {SCOPE_EMAIL_MAX_LENGTH} characters"),
			);
		}
	}
}

/// The `{api_key_id}` path parameter. It is echoed into error messages and
/// used in Redis keys, so it is bounded and may not hold control characters.
pub fn api_key_id(id: &str) -> Result<(), ApiError> {
	let mut problems = Problems::default();
	check_max_length(&mut problems, "/api_key_id", Some(id), ID_MAX_LENGTH);
	if id.chars().any(char::is_control) {
		problems.add("/api_key_id", "must not contain control characters");
	}
	problems.into_result("path", ())
}

fn check_max_length(problems: &mut Problems, path: &str, value: Option<&str>, max: usize) {
	if value.is_some_and(|value| length(value) > max) {
		problems.add(path, format!("must be at most {max} characters"));
	}
}

/// Deserializes a JSON body, reporting the first type error at its path.
fn deserialize<T: DeserializeOwned>(body: Option<&Value>) -> Result<T, ApiError> {
	// Checked first: serde would also build a struct from a JSON array.
	let Some(body) = body.filter(|body| body.is_object()) else {
		return Err(invalid_body("/", "expected a JSON object"));
	};
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		// serde reports a missing field at its parent object; point at the
		// field itself so `{}` is reported at `/name`, not `/`.
		if let Some(field) = missing_field(&message) {
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		invalid_body(&path, &message)
	})
}

fn invalid_body(path: &str, message: &str) -> ApiError {
	let mut problems = Problems::default();
	problems.add(path, message);
	ApiError::validation("body", problems.0)
}

/// `scope[0].email` as the JSON pointer `/scope/0/email` (`/` for the root).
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

/// The field named by serde's "missing field `name`" message.
fn missing_field(message: &str) -> Option<&str> {
	message.strip_prefix("missing field `")?.split('`').next()
}

/// The raw `GET /v1` query string parameters.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListParams {
	cursor: Option<String>,
	page: Option<String>,
	limit: Option<String>,
	enabled: Option<String>,
	user_id: Option<String>,
	q: Option<String>,
	sort: Option<String>,
}

/// `GET /v1` query after validation, with defaults applied.
#[derive(Debug, Clone, PartialEq)]
pub struct ListQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	pub enabled: Option<bool>,
	pub user_id: Option<String>,
	pub q: Option<String>,
	pub sort: Option<String>,
}

pub fn list_query(params: ListParams) -> Result<ListQuery, ApiError> {
	let mut problems = Problems::default();
	let page = whole_number(&mut problems, "/page", params.page, 1, None, 1);
	let limit = whole_number(
		&mut problems,
		"/limit",
		params.limit,
		1,
		Some(MAX_PAGE_SIZE),
		DEFAULT_PAGE_SIZE,
	);
	let enabled = match params.enabled.as_deref() {
		None => None,
		Some("true") => Some(true),
		Some("false") => Some(false),
		Some(_) => {
			problems.add("/enabled", "must be true or false");
			None
		}
	};
	if params
		.sort
		.as_deref()
		.is_some_and(|sort| !SORT_PATTERN.is_match(sort))
	{
		problems.add(
			"/sort",
			"must be comma-separated field:order rules such as createdAt:desc,name:asc",
		);
	}
	check_max_length(
		&mut problems,
		"/cursor",
		params.cursor.as_deref(),
		CURSOR_MAX_LENGTH,
	);
	check_max_length(
		&mut problems,
		"/userId",
		params.user_id.as_deref(),
		ID_MAX_LENGTH,
	);
	check_max_length(&mut problems, "/q", params.q.as_deref(), ID_MAX_LENGTH);
	problems.into_result(
		"query",
		ListQuery {
			cursor: params.cursor,
			page,
			limit,
			enabled,
			user_id: params.user_id,
			q: params.q,
			sort: params.sort,
		},
	)
}

/// A whole number in `min..=max`, or `default` when absent. Values such as
/// `2.0` are accepted; `1.5` is not, since it cannot be a LIMIT or OFFSET.
fn whole_number(
	problems: &mut Problems,
	path: &str,
	raw: Option<String>,
	min: i64,
	max: Option<i64>,
	default: i64,
) -> i64 {
	let Some(raw) = raw else { return default };
	let number = raw
		.trim()
		.parse::<f64>()
		.ok()
		.filter(|n| n.is_finite() && n.fract() == 0.0);
	let in_range = |n: f64| n >= min as f64 && max.is_none_or(|max| n <= max as f64);
	match number {
		Some(n) if in_range(n) => n as i64,
		_ => {
			let range = match max {
				Some(max) => format!("from {min} to {max}"),
				None => format!("of at least {min}"),
			};
			problems.add(path, format!("must be a whole number {range}"));
			default
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// `(path, message)` of each problem in a 422.
	fn problems(error: ApiError) -> Vec<(String, String)> {
		assert_eq!(error.status.as_u16(), 422);
		error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| (e.path, e.message))
			.collect()
	}

	fn paths(error: ApiError) -> Vec<String> {
		problems(error).into_iter().map(|(path, _)| path).collect()
	}

	#[test]
	fn create_accepts_a_name_and_scope_and_ignores_extra_fields() {
		let body = create_body(Some(&json!({
			"name": "Key",
			"scope": [{"domainId": "d1"}, {"domainId": "d2", "email": null}, {"domainId": "d3", "email": "a@b.c"}],
			"extra": 1
		})))
		.unwrap();
		assert_eq!(body.name, "Key");
		let emails: Vec<Option<&str>> = body
			.scope
			.as_deref()
			.unwrap()
			.iter()
			.map(|entry| entry.email.as_deref())
			.collect();
		assert_eq!(emails, [None, None, Some("a@b.c")]);
	}

	#[test]
	fn create_rejects_a_missing_or_badly_sized_name() {
		let missing = problems(create_body(Some(&json!({}))).unwrap_err());
		assert_eq!(missing.len(), 1);
		assert_eq!(missing[0].0, "/name");
		assert!(missing[0].1.contains("missing field `name`"));

		assert_eq!(
			problems(create_body(Some(&json!({"name": ""}))).unwrap_err()),
			[(
				"/name".to_string(),
				"must be 1 to 255 characters".to_string()
			)]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"name": "x".repeat(256)}))).unwrap_err()),
			["/name"]
		);
		assert!(create_body(Some(&json!({"name": "x".repeat(255)}))).is_ok());
		// 128 emoji are 256 UTF-16 units.
		assert_eq!(
			paths(create_body(Some(&json!({"name": "😀".repeat(128)}))).unwrap_err()),
			["/name"]
		);
		let wrong_type = problems(create_body(Some(&json!({"name": 5}))).unwrap_err());
		assert_eq!(wrong_type[0].0, "/name");
		assert!(wrong_type[0].1.contains("expected a string"));
	}

	#[test]
	fn body_must_be_a_json_object() {
		assert_eq!(paths(create_body(None).unwrap_err()), ["/"]);
		assert_eq!(paths(update_body(Some(&json!([1, 2]))).unwrap_err()), ["/"]);
		assert_eq!(
			create_body(None).unwrap_err().body.why.as_deref(),
			Some("The body did not match the schema for this endpoint.")
		);
	}

	#[test]
	fn scope_entries_are_checked_at_their_path() {
		let body = |scope: Value| create_body(Some(&json!({"name": "k", "scope": scope})));
		assert_eq!(
			paths(body(json!([{"email": "a@b.c"}])).unwrap_err()),
			["/scope/0/domainId"]
		);
		assert_eq!(
			paths(body(json!([{"domainId": "d"}, {"domainId": "d", "email": 3}])).unwrap_err()),
			["/scope/1/email"]
		);
		assert_eq!(paths(body(json!(["x"])).unwrap_err()), ["/scope/0"]);
		assert_eq!(
			paths(body(json!([{"domainId": "d", "email": "e".repeat(256)}])).unwrap_err()),
			["/scope/0/email"]
		);
		assert_eq!(paths(body(json!(null)).unwrap_err()), ["/scope"]);
		let too_many: Vec<Value> = (0..101)
			.map(|i| json!({"domainId": i.to_string()}))
			.collect();
		assert_eq!(paths(body(json!(too_many)).unwrap_err()), ["/scope"]);
		let at_limit: Vec<Value> = (0..100)
			.map(|i| json!({"domainId": i.to_string()}))
			.collect();
		assert!(body(json!(at_limit)).is_ok());
	}

	#[test]
	fn update_fields_are_optional_but_not_null() {
		assert_eq!(
			update_body(Some(&json!({}))).unwrap(),
			UpdateApiKeyBody {
				name: None,
				scope: None
			}
		);
		assert_eq!(
			update_body(Some(&json!({"scope": []}))).unwrap().scope,
			Some(vec![])
		);
		assert_eq!(
			paths(update_body(Some(&json!({"name": null}))).unwrap_err()),
			["/name"]
		);
		assert_eq!(
			paths(update_body(Some(&json!({"name": ""}))).unwrap_err()),
			["/name"]
		);
	}

	#[test]
	fn api_key_ids_are_bounded_and_printable() {
		assert!(api_key_id("api_key_abc").is_ok());
		assert!(api_key_id(&"a".repeat(255)).is_ok());
		assert_eq!(
			paths(api_key_id(&"a".repeat(256)).unwrap_err()),
			["/api_key_id"]
		);
		for id in ["api_key\n", "api\u{0}key", "a\u{1b}[31m"] {
			assert_eq!(
				paths(api_key_id(id).unwrap_err()),
				["/api_key_id"],
				"{id:?}"
			);
		}
	}

	fn query(pairs: &[(&str, &str)]) -> Result<ListQuery, ApiError> {
		let mut params = ListParams::default();
		for (name, value) in pairs {
			let value = Some(value.to_string());
			match *name {
				"cursor" => params.cursor = value,
				"page" => params.page = value,
				"limit" => params.limit = value,
				"enabled" => params.enabled = value,
				"userId" => params.user_id = value,
				"q" => params.q = value,
				"sort" => params.sort = value,
				_ => panic!("unknown parameter {name}"),
			}
		}
		list_query(params)
	}

	#[test]
	fn list_query_defaults_and_values() {
		let parsed = query(&[]).unwrap();
		assert_eq!((parsed.page, parsed.limit, parsed.enabled), (1, 10, None));

		let parsed = query(&[
			("page", "3"),
			("limit", "100"),
			("enabled", "false"),
			("userId", "u1"),
			("q", "prod"),
			("sort", "name:asc,createdAt:desc"),
			("cursor", "abc"),
		])
		.unwrap();
		assert_eq!(
			parsed,
			ListQuery {
				cursor: Some("abc".into()),
				page: 3,
				limit: 100,
				enabled: Some(false),
				user_id: Some("u1".into()),
				q: Some("prod".into()),
				sort: Some("name:asc,createdAt:desc".into()),
			}
		);
		assert_eq!(query(&[("page", "2.0")]).unwrap().page, 2);
	}

	#[test]
	fn list_query_problems() {
		assert_eq!(
			paths(
				query(&[
					("page", "0"),
					("limit", "101"),
					("enabled", "yes"),
					("sort", "name"),
					("cursor", &"c".repeat(513)),
				])
				.unwrap_err()
			),
			["/page", "/limit", "/enabled", "/sort", "/cursor"]
		);
		assert_eq!(paths(query(&[("limit", "abc")]).unwrap_err()), ["/limit"]);
		assert_eq!(
			paths(query(&[("userId", &"u".repeat(256)), ("q", &"q".repeat(256))]).unwrap_err()),
			["/userId", "/q"]
		);
		assert!(query(&[("userId", &"u".repeat(255)), ("q", &"q".repeat(255))]).is_ok());
		assert_eq!(paths(query(&[("sort", "")]).unwrap_err()), ["/sort"]);
	}

	#[test]
	fn page_and_limit_must_be_whole_numbers() {
		assert_eq!(
			problems(query(&[("page", "1.5"), ("limit", "2.5")]).unwrap_err()),
			[
				(
					"/page".to_string(),
					"must be a whole number of at least 1".to_string()
				),
				(
					"/limit".to_string(),
					"must be a whole number from 1 to 100".to_string()
				),
			]
		);
		assert_eq!(
			paths(query(&[("page", "Infinity")]).unwrap_err()),
			["/page"]
		);
	}
}
