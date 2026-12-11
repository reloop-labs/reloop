//! Request validation: JSON bodies, list queries and the campaign id in
//! paths.
//!
//! Bodies are deserialized into the typed structs in `models.rs`, then
//! explicit checks cover what types cannot say (lengths, counts). Any problem
//! is a 422 whose `errors` point at the field with a JSON pointer such as
//! `/name` or `/csvEmails/3`. Business rules (empty name after trimming, a
//! past schedule) stay in the handlers, as 400s with the TS messages.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
	config::{
		DEFAULT_PAGE_SIZE, MAX_OFFSET, MAX_PAGE_SIZE, RECIPIENTS_DEFAULT_PAGE_SIZE,
		RECIPIENTS_MAX_PAGE_SIZE,
	},
	errors,
	models::{
		CreateCampaignBody, RECIPIENT_CATEGORIES, RECIPIENT_STATUSES, ScheduleBody, TestSendBody,
		UpdateCampaignBody,
	},
};

/// Columns that are `varchar(255)`; longer values were a 500 from the DB.
pub const SHORT_TEXT_MAX: usize = 255;
/// `preview_text` is `text`; bounded so audit entries and rows stay small.
pub const PREVIEW_TEXT_MAX: usize = 1_000;
/// The composed email. Mail has no limit of its own; this is far above any
/// real campaign (inline images belong in uploads).
pub const CONTENT_HTML_MAX: usize = 5_000_000;
/// Serialized size of the TipTap document.
pub const CONTENT_JSON_MAX_BYTES: usize = 5_000_000;
pub const CSV_EMAILS_MAX: usize = 50_000;
/// RFC 5321 path limit.
pub const TEST_TO_MAX: usize = 320;
pub const TEST_VARIABLES_MAX: usize = 200;
pub const TEST_VARIABLE_VALUE_MAX: usize = 10_000;
pub const SEARCH_MAX: usize = 255;
pub const CURSOR_MAX_LENGTH: usize = 512;
pub const ID_MAX_LENGTH: usize = 255;
/// Request body limit for create and update (50,000 CSV addresses plus
/// content); everything else keeps axum's 2 MB default.
pub const LARGE_BODY_LIMIT: usize = 16 * 1024 * 1024;

static STATUS_LIST_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"^(draft|scheduled|sending|sent|cancelled)(,(draft|scheduled|sending|sent|cancelled))*$",
	)
	.unwrap()
});

/// TypeBox's `date-time` format, which the TS schedule body used.
static DATE_TIME_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)^\d\d\d\d-[0-1]\d-[0-3]\d[t\s](?:[0-2]\d:[0-5]\d:[0-5]\d|23:59:60)(?:\.\d+)?(?:z|[+-]\d\d(?::?\d\d)?)$",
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
}

/// Lengths in UTF-16 units, as TypeBox and the dashboard count them.
pub fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

fn check_name(problems: &mut Problems, name: &str) {
	if !(1..=SHORT_TEXT_MAX).contains(&length(name)) {
		problems.add("/name", format!("must be 1 to {SHORT_TEXT_MAX} characters"));
	}
}

fn check_content(problems: &mut Problems, content: Option<&[Value]>, html: Option<&str>) {
	if let Some(content) = content {
		let size = serde_json::to_vec(content).map_or(usize::MAX, |bytes| bytes.len());
		if size > CONTENT_JSON_MAX_BYTES {
			problems.add(
				"/content",
				format!("must be at most {CONTENT_JSON_MAX_BYTES} bytes of JSON"),
			);
		}
	}
	problems.max("/contentHtml", html, CONTENT_HTML_MAX);
}

fn check_csv(problems: &mut Problems, emails: Option<&[String]>) {
	let Some(emails) = emails else { return };
	if emails.len() > CSV_EMAILS_MAX {
		problems.add(
			"/csvEmails",
			format!("must have at most {CSV_EMAILS_MAX} items"),
		);
		return;
	}
	// Only the first few offenders, so a bad file doesn't make a huge 422.
	for (index, email) in emails
		.iter()
		.enumerate()
		.filter(|(_, e)| length(e.trim()) > SHORT_TEXT_MAX)
		.take(10)
	{
		let _ = email;
		problems.add(
			format!("/csvEmails/{index}"),
			format!("must be at most {SHORT_TEXT_MAX} characters"),
		);
	}
}

/// `POST /v1/create`. `body` is `None` when the request had no JSON body.
pub fn create_body(body: Option<&Value>) -> Result<CreateCampaignBody, ApiError> {
	let body: CreateCampaignBody = deserialize(body)?;
	let mut p = Problems::default();
	check_name(&mut p, &body.name);
	p.max("/subject", body.subject.as_deref(), SHORT_TEXT_MAX);
	p.max(
		"/previewText",
		body.preview_text.as_deref(),
		PREVIEW_TEXT_MAX,
	);
	p.max("/fromName", body.from_name.as_deref(), SHORT_TEXT_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/replyTo", body.reply_to.as_deref(), SHORT_TEXT_MAX);
	p.max(
		"/audienceTargetId",
		body.audience_target_id.as_deref(),
		ID_MAX_LENGTH,
	);
	p.max(
		"/audienceTargetName",
		body.audience_target_name.as_deref(),
		SHORT_TEXT_MAX,
	);
	p.max("/templateId", body.template_id.as_deref(), ID_MAX_LENGTH);
	p.max("/scheduledAt", body.scheduled_at.as_deref(), 64);
	check_content(
		&mut p,
		body.content.as_deref(),
		body.content_html.as_deref(),
	);
	check_csv(&mut p, body.csv_emails.as_deref());
	p.into_result("body", body)
}

/// `PATCH /v1/{id}`.
pub fn update_body(body: Option<&Value>) -> Result<UpdateCampaignBody, ApiError> {
	let body: UpdateCampaignBody = deserialize(body)?;
	let mut p = Problems::default();
	if let Some(name) = &body.name {
		check_name(&mut p, name);
	}
	p.max("/subject", body.subject.as_deref(), SHORT_TEXT_MAX);
	p.max(
		"/previewText",
		body.preview_text.as_deref(),
		PREVIEW_TEXT_MAX,
	);
	p.max("/fromName", body.from_name.as_deref(), SHORT_TEXT_MAX);
	p.max("/fromEmail", body.from_email.as_deref(), SHORT_TEXT_MAX);
	p.max("/replyTo", body.reply_to.as_deref(), SHORT_TEXT_MAX);
	p.max(
		"/audienceTargetId",
		body.audience_target_id.as_deref(),
		ID_MAX_LENGTH,
	);
	p.max(
		"/audienceTargetName",
		body.audience_target_name.as_deref(),
		SHORT_TEXT_MAX,
	);
	p.max("/templateId", body.template_id.as_deref(), ID_MAX_LENGTH);
	check_content(
		&mut p,
		body.content.as_deref(),
		body.content_html.as_deref(),
	);
	check_csv(&mut p, body.csv_emails.as_deref());
	p.into_result("body", body)
}

/// `POST /v1/{id}/schedule`: the time must have TypeBox's `date-time`
/// format (422 otherwise); whether it is in the future is the handler's 400.
pub fn schedule_body(body: Option<&Value>) -> Result<DateTime<Utc>, ApiError> {
	let body: ScheduleBody = deserialize(body)?;
	let mut p = Problems::default();
	let parsed =
		if length(&body.scheduled_at) <= 64 && DATE_TIME_FORMAT.is_match(&body.scheduled_at) {
			parse_js_date(&body.scheduled_at)
		} else {
			None
		};
	if parsed.is_none() {
		p.add("/scheduledAt", "must be an ISO 8601 date-time");
	}
	p.into_result("body", parsed.unwrap_or_default())
}

/// `POST /v1/{id}/test`.
pub fn test_body(body: Option<&Value>) -> Result<TestSendBody, ApiError> {
	let body: TestSendBody = deserialize(body)?;
	let mut p = Problems::default();
	p.max("/to", Some(&body.to), TEST_TO_MAX);
	if let Some(variables) = &body.variables {
		if variables.len() > TEST_VARIABLES_MAX {
			p.add(
				"/variables",
				format!("must have at most {TEST_VARIABLES_MAX} entries"),
			);
		}
		for (key, value) in variables.iter().take(TEST_VARIABLES_MAX) {
			let size = match value {
				Value::String(s) => length(s),
				other => other.to_string().len(),
			};
			if size > TEST_VARIABLE_VALUE_MAX || length(key) > SHORT_TEXT_MAX {
				p.add(
					format!("/variables/{key}"),
					format!("must be at most {TEST_VARIABLE_VALUE_MAX} characters"),
				);
			}
		}
	}
	p.into_result("body", body)
}

/// What `new Date(value)` would read, for the formats clients send: RFC 3339
/// with any offset, a zone-less date-time (UTC, as the servers run in UTC)
/// or a bare date (UTC midnight). `None` is JS's `Invalid Date`.
pub fn parse_js_date(value: &str) -> Option<DateTime<Utc>> {
	let value = value.trim();
	if let Ok(at) = DateTime::parse_from_rfc3339(value) {
		return Some(at.with_timezone(&Utc));
	}
	// `+0530` offsets, which JS accepts and RFC 3339 does not.
	if let Ok(at) = DateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f%z") {
		return Some(at.with_timezone(&Utc));
	}
	for format in [
		"%Y-%m-%dT%H:%M:%S%.f",
		"%Y-%m-%dT%H:%M",
		"%Y-%m-%d %H:%M:%S%.f",
	] {
		if let Ok(at) = NaiveDateTime::parse_from_str(value, format) {
			return Some(at.and_utc());
		}
	}
	NaiveDate::parse_from_str(value, "%Y-%m-%d")
		.ok()
		.and_then(|d| d.and_hms_opt(0, 0, 0))
		.map(|at| at.and_utc())
}

/// The `{id}` path parameter. It is echoed into error messages, so it is
/// bounded and may not hold control characters.
pub fn campaign_id(id: &str) -> Result<(), ApiError> {
	let mut p = Problems::default();
	p.max("/id", Some(id), ID_MAX_LENGTH);
	if id.chars().any(char::is_control) {
		p.add("/id", "must not contain control characters");
	}
	p.into_result("path", ())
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

fn missing_field(message: &str) -> Option<&str> {
	message.strip_prefix("missing field `")?.split('`').next()
}

/// A whole number, or `default` when absent. `None` (with a problem added)
/// when it is not a whole number.
fn whole_number(p: &mut Problems, path: &str, raw: Option<&str>, default: i64) -> i64 {
	let Some(raw) = raw else { return default };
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

/// `page` and `limit` as the TS controllers used them: `page` below 1 is 1
/// and `limit` above the maximum is the maximum (`Math.max` / `Math.min`).
/// A `limit` below 1 was a 500 or an empty page there; it is a 422 here.
/// `page × limit` past [`MAX_OFFSET`] is a 422 that points at `cursor`.
fn page_and_limit(
	p: &mut Problems,
	page: Option<&str>,
	limit: Option<&str>,
	default_limit: i64,
	max_limit: i64,
) -> (i64, i64) {
	let page = whole_number(p, "/page", page, 1).max(1);
	let limit = whole_number(p, "/limit", limit, default_limit);
	if limit < 1 {
		p.add("/limit", format!("must be from 1 to {max_limit}"));
	}
	(page, limit.clamp(1, max_limit))
}

fn check_offset(page: i64, limit: i64, cursor: Option<&str>) -> Result<(), ApiError> {
	if cursor.is_none_or(str::is_empty) && (page - 1).saturating_mul(limit) > MAX_OFFSET {
		return Err(errors::page_too_deep(MAX_OFFSET));
	}
	Ok(())
}

/// The raw `GET /v1/list` query string.
#[derive(Debug, Default, Deserialize)]
pub struct ListParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
	pub search: Option<String>,
	pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	/// Trimmed; `None` when blank.
	pub search: Option<String>,
	/// Distinct statuses, in request order.
	pub statuses: Vec<String>,
}

pub fn list_query(params: ListParams) -> Result<ListQuery, ApiError> {
	let mut p = Problems::default();
	let (page, limit) = page_and_limit(
		&mut p,
		params.page.as_deref(),
		params.limit.as_deref(),
		DEFAULT_PAGE_SIZE,
		MAX_PAGE_SIZE,
	);
	if params
		.status
		.as_deref()
		.is_some_and(|s| !STATUS_LIST_PATTERN.is_match(s))
	{
		p.add(
			"/status",
			"must be one or more of draft, scheduled, sending, sent, cancelled, comma-separated",
		);
	}
	p.max("/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	p.max("/search", params.search.as_deref(), SEARCH_MAX);
	let mut statuses: Vec<String> = Vec::new();
	for status in params.status.as_deref().unwrap_or_default().split(',') {
		if !status.is_empty() && !statuses.iter().any(|s| s == status) {
			statuses.push(status.to_string());
		}
	}
	let query = p.into_result(
		"query",
		ListQuery {
			cursor: params.cursor.filter(|c| !c.is_empty()),
			page,
			limit,
			search: blank_to_none(params.search),
			statuses,
		},
	)?;
	check_offset(query.page, query.limit, query.cursor.as_deref())?;
	Ok(query)
}

/// The raw `GET /v1/{id}/recipients` query string.
#[derive(Debug, Default, Deserialize)]
pub struct RecipientParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
	pub status: Option<String>,
	pub category: Option<String>,
	pub search: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecipientQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	pub status: Option<String>,
	pub category: Option<String>,
	pub search: Option<String>,
}

pub fn recipient_query(params: RecipientParams) -> Result<RecipientQuery, ApiError> {
	let mut p = Problems::default();
	let (page, limit) = page_and_limit(
		&mut p,
		params.page.as_deref(),
		params.limit.as_deref(),
		RECIPIENTS_DEFAULT_PAGE_SIZE,
		RECIPIENTS_MAX_PAGE_SIZE,
	);
	if let Some(status) = params.status.as_deref()
		&& !RECIPIENT_STATUSES.contains(&status)
	{
		p.add(
			"/status",
			format!("must be one of {}", RECIPIENT_STATUSES.join(", ")),
		);
	}
	if let Some(category) = params.category.as_deref()
		&& !RECIPIENT_CATEGORIES.contains(&category)
	{
		p.add(
			"/category",
			format!("must be one of {}", RECIPIENT_CATEGORIES.join(", ")),
		);
	}
	p.max("/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	p.max("/search", params.search.as_deref(), SEARCH_MAX);
	let query = p.into_result(
		"query",
		RecipientQuery {
			cursor: params.cursor.filter(|c| !c.is_empty()),
			page,
			limit,
			status: params.status,
			category: params.category,
			search: blank_to_none(params.search),
		},
	)?;
	// The clicked tab cannot use a cursor (400 in the handler), so only the
	// offset is capped for it.
	check_offset(query.page, query.limit, query.cursor.as_deref())?;
	Ok(query)
}

fn blank_to_none(value: Option<String>) -> Option<String> {
	value
		.map(|v| v.trim().to_string())
		.filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
	use chrono::TimeZone;
	use serde_json::json;

	use super::*;

	fn paths(error: ApiError) -> Vec<String> {
		assert_eq!(error.status.as_u16(), 422, "{:?}", error.body);
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn create_requires_name_and_audience_and_ignores_extra_fields() {
		let body = create_body(Some(&json!({"name": "N", "audienceType": "csv", "x": 1}))).unwrap();
		assert_eq!(body.name, "N");
		assert_eq!(body.audience_type.as_str(), "csv");
		assert_eq!(
			paths(create_body(Some(&json!({"audienceType": "all"}))).unwrap_err()),
			["/name"]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"name": "n"}))).unwrap_err()),
			["/audienceType"]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"name": "n", "audienceType": "segment"}))).unwrap_err()),
			["/audienceType"]
		);
		assert_eq!(paths(create_body(None).unwrap_err()), ["/"]);
		assert_eq!(paths(create_body(Some(&json!([1]))).unwrap_err()), ["/"]);
	}

	#[test]
	fn create_bounds_every_text_field() {
		let long = "x".repeat(256);
		let body = json!({
			"name": long, "audienceType": "all", "subject": long, "fromName": long,
			"fromEmail": long, "replyTo": long, "audienceTargetName": long,
			"previewText": "p".repeat(1001), "templateId": long, "audienceTargetId": long,
		});
		assert_eq!(
			paths(create_body(Some(&body)).unwrap_err()),
			[
				"/name",
				"/subject",
				"/previewText",
				"/fromName",
				"/fromEmail",
				"/replyTo",
				"/audienceTargetId",
				"/audienceTargetName",
				"/templateId"
			]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"name": "", "audienceType": "all"}))).unwrap_err()),
			["/name"]
		);
		// 128 emoji are 256 UTF-16 units.
		assert_eq!(
			paths(
				create_body(Some(
					&json!({"name": "😀".repeat(128), "audienceType": "all"})
				))
				.unwrap_err()
			),
			["/name"]
		);
	}

	#[test]
	fn nulls_are_type_errors_not_omissions() {
		assert_eq!(
			paths(
				create_body(Some(
					&json!({"name": "n", "audienceType": "all", "subject": null})
				))
				.unwrap_err()
			),
			["/subject"]
		);
		assert_eq!(
			paths(update_body(Some(&json!({"templateId": null}))).unwrap_err()),
			["/templateId"]
		);
		assert!(update_body(Some(&json!({}))).is_ok());
	}

	#[test]
	fn csv_lists_are_capped_in_count_and_item_length() {
		let too_many: Vec<String> = (0..50_001).map(|i| format!("{i}@x.test")).collect();
		assert_eq!(
			paths(update_body(Some(&json!({"csvEmails": too_many}))).unwrap_err()),
			["/csvEmails"]
		);
		let at_limit: Vec<String> = (0..50_000).map(|i| format!("{i}@x.test")).collect();
		assert!(update_body(Some(&json!({"csvEmails": at_limit}))).is_ok());
		assert_eq!(
			paths(
				update_body(Some(
					&json!({"csvEmails": ["a@b.c", format!("{}@x", "a".repeat(260))]})
				))
				.unwrap_err()
			),
			["/csvEmails/1"]
		);
		assert_eq!(
			paths(update_body(Some(&json!({"csvEmails": ["a", 3]}))).unwrap_err()),
			["/csvEmails/1"]
		);
	}

	#[test]
	fn schedule_needs_a_date_time() {
		let at = schedule_body(Some(&json!({"scheduledAt": "2030-01-02T03:04:05.678Z"}))).unwrap();
		assert_eq!(
			at,
			Utc.with_ymd_and_hms(2030, 1, 2, 3, 4, 5).unwrap()
				+ chrono::Duration::milliseconds(678)
		);
		assert!(schedule_body(Some(&json!({"scheduledAt": "2030-01-02T03:04:05+02:00"}))).is_ok());
		for bad in ["tomorrow", "2030-01-02", "2030-01-02T03:04:05", ""] {
			assert_eq!(
				paths(schedule_body(Some(&json!({"scheduledAt": bad}))).unwrap_err()),
				["/scheduledAt"],
				"{bad}"
			);
		}
		assert_eq!(
			paths(schedule_body(Some(&json!({}))).unwrap_err()),
			["/scheduledAt"]
		);
	}

	#[test]
	fn js_dates() {
		let utc = |s: &str| parse_js_date(s).map(|d| d.to_rfc3339());
		assert_eq!(
			utc("2030-01-02T03:04:05Z").as_deref(),
			Some("2030-01-02T03:04:05+00:00")
		);
		assert_eq!(
			utc("2030-01-02T03:04:05+0100").as_deref(),
			Some("2030-01-02T02:04:05+00:00")
		);
		assert_eq!(
			utc("2030-01-02T03:04:05").as_deref(),
			Some("2030-01-02T03:04:05+00:00")
		);
		assert_eq!(
			utc("2030-01-02").as_deref(),
			Some("2030-01-02T00:00:00+00:00")
		);
		assert_eq!(utc("nope"), None);
		assert_eq!(utc("2030-02-30T00:00:00Z"), None);
	}

	#[test]
	fn test_body_bounds() {
		assert!(test_body(Some(&json!({"to": "a@b.c", "variables": {"x": 1}}))).is_ok());
		assert_eq!(paths(test_body(Some(&json!({}))).unwrap_err()), ["/to"]);
		assert_eq!(
			paths(test_body(Some(&json!({"to": "a".repeat(321)}))).unwrap_err()),
			["/to"]
		);
		assert_eq!(
			paths(test_body(Some(&json!({"to": "a@b.c", "variables": []}))).unwrap_err()),
			["/variables"]
		);
	}

	#[test]
	fn ids_are_bounded_and_printable() {
		assert!(campaign_id("cmp_abc").is_ok());
		assert_eq!(paths(campaign_id(&"a".repeat(256)).unwrap_err()), ["/id"]);
		assert_eq!(paths(campaign_id("cmp\n").unwrap_err()), ["/id"]);
	}

	fn list(pairs: &[(&str, &str)]) -> Result<ListQuery, ApiError> {
		let mut params = ListParams::default();
		for (k, v) in pairs {
			let v = Some(v.to_string());
			match *k {
				"cursor" => params.cursor = v,
				"page" => params.page = v,
				"limit" => params.limit = v,
				"search" => params.search = v,
				"status" => params.status = v,
				_ => panic!("{k}"),
			}
		}
		list_query(params)
	}

	#[test]
	fn list_query_clamps_like_the_ts_controller() {
		let q = list(&[]).unwrap();
		assert_eq!((q.page, q.limit, q.cursor, q.search), (1, 10, None, None));
		assert_eq!(list(&[("page", "0")]).unwrap().page, 1);
		assert_eq!(list(&[("page", "-3")]).unwrap().page, 1);
		assert_eq!(list(&[("limit", "500")]).unwrap().limit, 100);
		assert_eq!(list(&[("search", "  ")]).unwrap().search, None);
		assert_eq!(
			list(&[("status", "draft,sent,draft")]).unwrap().statuses,
			["draft", "sent"]
		);
	}

	#[test]
	fn list_query_problems() {
		assert_eq!(
			paths(
				list(&[
					("page", "1.5"),
					("limit", "0"),
					("status", "draft,"),
					("cursor", &"c".repeat(513)),
					("search", &"s".repeat(256)),
				])
				.unwrap_err()
			),
			["/page", "/limit", "/status", "/cursor", "/search"]
		);
		assert_eq!(paths(list(&[("limit", "abc")]).unwrap_err()), ["/limit"]);
		assert_eq!(paths(list(&[("status", "")]).unwrap_err()), ["/status"]);
	}

	#[test]
	fn deep_offsets_point_at_the_cursor() {
		assert!(list(&[("page", "101"), ("limit", "100")]).is_ok());
		let error = list(&[("page", "102"), ("limit", "100")]).unwrap_err();
		assert_eq!(paths(error), ["/cursor"]);
		assert!(list(&[("page", "102"), ("limit", "100"), ("cursor", "c")]).is_ok());
	}

	#[test]
	fn recipient_query_enums() {
		let mut params = RecipientParams {
			status: Some("sent".into()),
			category: Some("clicked".into()),
			..Default::default()
		};
		let q = recipient_query(params).unwrap();
		assert_eq!((q.page, q.limit), (1, 50));
		params = RecipientParams {
			status: Some("bogus".into()),
			category: Some("blocked".into()),
			limit: Some("1000".into()),
			..Default::default()
		};
		assert_eq!(
			paths(recipient_query(params).unwrap_err()),
			["/status", "/category"]
		);
		let q = recipient_query(RecipientParams {
			limit: Some("1000".into()),
			..Default::default()
		})
		.unwrap();
		assert_eq!(q.limit, 100);
	}
}
