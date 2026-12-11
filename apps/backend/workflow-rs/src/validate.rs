//! Request validation: JSON bodies, queries and path ids, standing in for
//! the TS routes' TypeBox schemas (422 with JSON-pointer paths; the exact
//! TypeBox wording is not part of the contract).
//!
//! Bodies are deserialized into the typed structs in `models.rs`, then
//! explicit checks cover what types cannot say (lengths, counts, formats).
//! Business rules stay in the handlers as 400s with the TS messages.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDateTime, Utc};
use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
	config::{
		DEFAULT_METRICS_DAYS, DEFAULT_PAGE_SIZE, MAX_METRICS_DAYS, MAX_OFFSET, MAX_PAGE_SIZE,
	},
	errors,
	js::length,
	models::{
		CreateAutomationBody, CreateEventBody, EnrollBody, Patch, PropertyInput, TrackBody,
		UpdateAutomationBody, UpdateEventBody,
	},
};

pub const NAME_MAX: usize = 255;
pub const DESCRIPTION_MAX: usize = 2_000;
pub const STEPS_MAX: usize = 200;
pub const CONNECTIONS_MAX: usize = 400;
pub const PERSON_NAME_MAX: usize = 255;
pub const EVENT_KEY_MAX: usize = 128;
pub const PROPERTIES_MAX: usize = 50;
pub const PROPERTY_NAME_MAX: usize = 128;
/// `custom_event_property.default_value` is `varchar(512)`; longer was a 500.
pub const DEFAULT_VALUE_MAX: usize = 512;
/// Contact columns are `varchar(255)`.
pub const EMAIL_MAX: usize = 255;
/// Ids are echoed in error messages, so they are bounded.
pub const ID_MAX: usize = 255;
pub const CURSOR_MAX: usize = 512;

/// TypeBox's `email` format (Elysia's), case-insensitive.
static EMAIL_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)^[a-z0-9!#$%&'*+/=?^_`{|}~-]+(?:\.[a-z0-9!#$%&'*+/=?^_`{|}~-]+)*@(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$",
	)
	.expect("valid regex")
});

/// TypeBox's `date-time` format.
static DATE_TIME_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(
		r"(?i)^\d\d\d\d-[0-1]\d-[0-3]\d[t\s](?:[0-2]\d:[0-5]\d:[0-5]\d|23:59:60)(?:\.\d+)?(?:z|[+-]\d\d(?::?\d\d)?)$",
	)
	.expect("valid regex")
});

/// Property names in a track payload: `^[a-zA-Z][a-zA-Z0-9_]*$`.
fn is_property_name(name: &str) -> bool {
	let mut chars = name.chars();
	chars.next().is_some_and(|c| c.is_ascii_alphabetic())
		&& chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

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

	fn between(&mut self, path: &str, value: Option<&str>, min: usize, max: usize) {
		if value.is_some_and(|value| !(min..=max).contains(&length(value))) {
			self.add(path, format!("must be {min} to {max} characters"));
		}
	}

	fn items(&mut self, path: &str, len: Option<usize>, max: usize) {
		if len.is_some_and(|len| len > max) {
			self.add(path, format!("must have at most {max} items"));
		}
	}

	fn email(&mut self, path: &str, value: Option<&str>) {
		if value.is_some_and(|v| length(v) > EMAIL_MAX || !EMAIL_FORMAT.is_match(v)) {
			self.add(path, "must be an email address");
		}
	}
}

/// Deserializes a JSON body, reporting the first type error at its path.
/// `None` (no JSON body) and non-objects are 422s, like TypeBox.
pub fn deserialize<T: DeserializeOwned>(body: Option<&Value>) -> Result<T, ApiError> {
	let Some(body) = body.filter(|body| body.is_object()) else {
		return Err(invalid("body", "/", "expected a JSON object"));
	};
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		if let Some(field) = missing_field(&message) {
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		invalid("body", &path, &message)
	})
}

fn invalid(on: &str, path: &str, message: &str) -> ApiError {
	let mut p = Problems::default();
	p.add(path, message);
	ApiError::validation(on, p.0)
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

fn description(p: &mut Problems, value: &Patch<String>) {
	if let Patch::Value(text) = value {
		p.max("/description", Some(text), DESCRIPTION_MAX);
	}
}

// ---- Automations --------------------------------------------------------------

pub fn create_automation(body: Option<&Value>) -> Result<CreateAutomationBody, ApiError> {
	let body: CreateAutomationBody = deserialize(body)?;
	let mut p = Problems::default();
	p.between("/name", Some(&body.name), 1, NAME_MAX);
	p.max("/description", body.description.as_deref(), DESCRIPTION_MAX);
	p.items("/steps", body.steps.as_ref().map(Vec::len), STEPS_MAX);
	p.items(
		"/connections",
		body.connections.as_ref().map(Vec::len),
		CONNECTIONS_MAX,
	);
	p.into_result("body", body)
}

pub fn update_automation(body: Option<&Value>) -> Result<UpdateAutomationBody, ApiError> {
	let body: UpdateAutomationBody = deserialize(body)?;
	let mut p = Problems::default();
	p.between("/name", body.name.as_deref(), 1, NAME_MAX);
	description(&mut p, &body.description);
	p.items("/steps", body.steps.as_ref().map(Vec::len), STEPS_MAX);
	p.items(
		"/connections",
		body.connections.as_ref().map(Vec::len),
		CONNECTIONS_MAX,
	);
	p.into_result("body", body)
}

pub fn enroll(body: Option<&Value>) -> Result<EnrollBody, ApiError> {
	let body: EnrollBody = deserialize(body)?;
	let mut p = Problems::default();
	p.max("/contactId", body.contact_id.as_deref(), ID_MAX);
	p.email("/email", body.email.as_deref());
	p.max("/firstName", body.first_name.as_deref(), PERSON_NAME_MAX);
	p.max("/lastName", body.last_name.as_deref(), PERSON_NAME_MAX);
	p.into_result("body", body)
}

// ---- Custom events ----------------------------------------------------------

fn properties(p: &mut Problems, properties: Option<&[PropertyInput]>) {
	let Some(properties) = properties else { return };
	p.items("/properties", Some(properties.len()), PROPERTIES_MAX);
	for (i, property) in properties.iter().enumerate().take(PROPERTIES_MAX) {
		let at = format!("/properties/{i}");
		if !(1..=PROPERTY_NAME_MAX).contains(&length(&property.name))
			|| !is_property_name(&property.name)
		{
			p.add(
				format!("{at}/name"),
				format!(
					"must be 1 to {PROPERTY_NAME_MAX} letters, numbers or \"_\", starting with a letter"
				),
			);
		}
		p.max(
			&format!("{at}/defaultValue"),
			property.default_value.as_deref(),
			DEFAULT_VALUE_MAX,
		);
		p.max(
			&format!("{at}/description"),
			property.description.as_deref(),
			DESCRIPTION_MAX,
		);
	}
}

pub fn create_event(body: Option<&Value>) -> Result<CreateEventBody, ApiError> {
	let body: CreateEventBody = deserialize(body)?;
	let mut p = Problems::default();
	p.between("/name", Some(&body.name), 1, NAME_MAX);
	p.between("/key", body.key.as_deref(), 1, EVENT_KEY_MAX);
	p.max("/description", body.description.as_deref(), DESCRIPTION_MAX);
	properties(&mut p, body.properties.as_deref());
	p.into_result("body", body)
}

pub fn update_event(body: Option<&Value>) -> Result<UpdateEventBody, ApiError> {
	let body: UpdateEventBody = deserialize(body)?;
	let mut p = Problems::default();
	p.between("/name", body.name.as_deref(), 1, NAME_MAX);
	description(&mut p, &body.description);
	properties(&mut p, body.properties.as_deref());
	p.into_result("body", body)
}

pub fn track(body: Option<&Value>) -> Result<TrackBody, ApiError> {
	let body: TrackBody = deserialize(body)?;
	let mut p = Problems::default();
	p.between("/event", Some(&body.event), 1, EVENT_KEY_MAX);
	p.max("/contactId", body.contact_id.as_deref(), ID_MAX);
	p.email("/email", body.email.as_deref());
	p.max("/firstName", body.first_name.as_deref(), PERSON_NAME_MAX);
	p.max("/lastName", body.last_name.as_deref(), PERSON_NAME_MAX);
	p.into_result("body", body)
}

// ---- Paths ---------------------------------------------------------------------

/// A path id (`automation_id`, `enrollment_id`, `event_id`): 1-255
/// characters without control characters, since it is echoed in errors.
pub fn path_id(name: &str, id: &str) -> Result<(), ApiError> {
	let mut p = Problems::default();
	let at = format!("/{name}");
	p.between(&at, Some(id), 1, ID_MAX);
	if id.chars().any(char::is_control) {
		p.add(&at, "must not contain control characters");
	}
	p.into_result("params", ())
}

// ---- Queries -----------------------------------------------------------------

/// A whole number within `min..=max`, or `default` when absent.
fn bounded(
	p: &mut Problems,
	path: &str,
	raw: Option<&str>,
	default: i64,
	min: i64,
	max: Option<i64>,
) -> i64 {
	let Some(raw) = raw else { return default };
	let parsed = raw
		.trim()
		.parse::<f64>()
		.ok()
		.filter(|n| n.is_finite() && n.fract() == 0.0 && n.abs() < 1e15)
		.map(|n| n as i64)
		.filter(|n| *n >= min && max.is_none_or(|max| *n <= max));
	match parsed {
		Some(n) => n,
		None => {
			p.add(
				path,
				match max {
					Some(max) => format!("must be a whole number from {min} to {max}"),
					None => format!("must be a whole number of at least {min}"),
				},
			);
			default
		}
	}
}

/// The raw `?page=&limit=` of the automation and event lists.
#[derive(Debug, Default, Deserialize)]
pub struct ListParams {
	pub page: Option<String>,
	pub limit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
	pub page: i64,
	pub limit: i64,
}

impl Page {
	pub fn offset(self) -> i64 {
		(self.page - 1).saturating_mul(self.limit)
	}
}

fn page(p: &mut Problems, page: Option<&str>, limit: Option<&str>) -> Page {
	Page {
		page: bounded(p, "/page", page, 1, 1, None),
		limit: bounded(
			p,
			"/limit",
			limit,
			DEFAULT_PAGE_SIZE,
			1,
			Some(MAX_PAGE_SIZE),
		),
	}
}

/// `page` and `limit`; past [`MAX_OFFSET`] items is a 422.
pub fn list_query(params: &ListParams) -> Result<Page, ApiError> {
	let mut p = Problems::default();
	let page = page(&mut p, params.page.as_deref(), params.limit.as_deref());
	let page = p.into_result("query", page)?;
	if page.offset() > MAX_OFFSET {
		return Err(errors::page_too_deep(MAX_OFFSET, false));
	}
	Ok(page)
}

/// The raw enrollments list query.
#[derive(Debug, Default, Deserialize)]
pub struct EnrollmentListParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
	pub status: Option<String>,
	pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnrollmentListQuery {
	pub cursor: Option<String>,
	pub page: Page,
	pub status: Option<String>,
	pub since: Option<NaiveDateTime>,
}

pub const ENROLLMENT_STATUSES: [&str; 4] = ["active", "completed", "cancelled", "failed"];

pub fn enrollment_list_query(
	params: &EnrollmentListParams,
) -> Result<EnrollmentListQuery, ApiError> {
	let mut p = Problems::default();
	let page = page(&mut p, params.page.as_deref(), params.limit.as_deref());
	p.max("/cursor", params.cursor.as_deref(), CURSOR_MAX);
	if let Some(status) = params.status.as_deref()
		&& !ENROLLMENT_STATUSES.contains(&status)
	{
		p.add(
			"/status",
			"must be one of active, completed, cancelled, failed",
		);
	}
	let since = match params.since.as_deref() {
		None => None,
		Some(raw) => {
			let parsed = (length(raw) <= 64 && DATE_TIME_FORMAT.is_match(raw))
				.then(|| parse_date_time(raw))
				.flatten();
			if parsed.is_none() {
				p.add("/since", "must be an ISO 8601 date-time");
			}
			parsed.map(|at| crate::db::to_millis(at.naive_utc()))
		}
	};
	let cursor = params.cursor.clone().filter(|c| !c.is_empty());
	let query = p.into_result(
		"query",
		EnrollmentListQuery {
			cursor,
			page,
			status: params.status.clone(),
			since,
		},
	)?;
	if query.cursor.is_none() && query.page.offset() > MAX_OFFSET {
		return Err(errors::page_too_deep(MAX_OFFSET, true));
	}
	Ok(query)
}

/// A TypeBox `date-time` as `new Date(value)` reads it.
fn parse_date_time(value: &str) -> Option<DateTime<Utc>> {
	if let Ok(at) = DateTime::parse_from_rfc3339(value) {
		return Some(at.with_timezone(&Utc));
	}
	let normalized = value.replacen([' ', 't'], "T", 1).replace('z', "Z");
	if let Ok(at) = DateTime::parse_from_rfc3339(&normalized) {
		return Some(at.with_timezone(&Utc));
	}
	// `+0530` / `+05` offsets.
	for format in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%dT%H:%M:%S%.f%#z"] {
		if let Ok(at) = DateTime::parse_from_str(&normalized, format) {
			return Some(at.with_timezone(&Utc));
		}
	}
	None
}

#[derive(Debug, Default, Deserialize)]
pub struct MetricsParams {
	pub days: Option<String>,
}

pub fn metrics_days(params: &MetricsParams) -> Result<i64, ApiError> {
	let mut p = Problems::default();
	let days = bounded(
		&mut p,
		"/days",
		params.days.as_deref(),
		DEFAULT_METRICS_DAYS,
		1,
		Some(MAX_METRICS_DAYS),
	);
	p.into_result("query", days)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn paths(error: ApiError) -> Vec<String> {
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn create_automation_checks_lengths_and_counts() {
		assert!(create_automation(Some(&json!({"name": "Welcome"}))).is_ok());
		let error = create_automation(Some(&json!({
			"name": "",
			"description": "x".repeat(2001),
			"steps": (0..201).map(|i| json!({"key": format!("s{i}"), "type": "delay"})).collect::<Vec<_>>(),
		})))
		.unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(paths(error), ["/name", "/description", "/steps"]);
		let error = create_automation(Some(&json!({"name": "x", "status": "paused"}))).unwrap_err();
		assert_eq!(paths(error), ["/status"]);
		let error = create_automation(None).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
	}

	#[test]
	fn update_automation_reads_null_description_and_raw_graphs() {
		let body = update_automation(Some(&json!({
			"description": null,
			"graph": {"nodes": [], "edges": []},
		})))
		.unwrap();
		assert_eq!(body.description, Patch::Null);
		assert!(body.graph.is_some());
		let body = update_automation(Some(&json!({}))).unwrap();
		assert_eq!(body.description, Patch::Absent);
		let error = update_automation(Some(&json!({"graph": {"nodes": [{"id": 1}], "edges": []}})))
			.unwrap_err();
		assert_eq!(paths(error), ["/graph/nodes/0/id"]);
	}

	#[test]
	fn emails_use_the_typebox_format() {
		assert!(enroll(Some(&json!({"email": "Ada@Example.com"}))).is_ok());
		for bad in ["nope", "a@b", "a b@c.d", "@x.io"] {
			assert!(enroll(Some(&json!({"email": bad}))).is_err(), "{bad}");
		}
	}

	#[test]
	fn event_properties_are_bounded() {
		let error = create_event(Some(&json!({
			"name": "Signed up",
			"properties": [
				{"name": "1bad"},
				{"name": "ok", "defaultValue": "x".repeat(513)},
			],
		})))
		.unwrap_err();
		assert_eq!(
			paths(error),
			["/properties/0/name", "/properties/1/defaultValue"]
		);
		let error = track(Some(&json!({"event": "e", "properties": [1]}))).unwrap_err();
		assert_eq!(paths(error), ["/properties"]);
	}

	#[test]
	fn list_queries_follow_the_typebox_bounds() {
		let q = |page: Option<&str>, limit: Option<&str>| {
			list_query(&ListParams {
				page: page.map(Into::into),
				limit: limit.map(Into::into),
			})
		};
		assert_eq!(q(None, None).unwrap(), Page { page: 1, limit: 50 });
		assert!(q(Some("0"), None).is_err());
		assert!(q(None, Some("101")).is_err());
		assert!(q(Some("1.5"), None).is_err());
		assert_eq!(q(Some("202"), Some("50")).unwrap_err().status.as_u16(), 422);
		assert!(q(Some("201"), Some("50")).is_ok());
	}

	#[test]
	fn enrollment_queries_parse_since_and_status() {
		let parsed = enrollment_list_query(&EnrollmentListParams {
			since: Some("2026-03-23T10:00:00.123456+02:00".into()),
			status: Some("active".into()),
			..Default::default()
		})
		.unwrap();
		assert_eq!(parsed.since.unwrap().to_string(), "2026-03-23 08:00:00.123");
		for (status, since) in [(Some("done"), None), (None, Some("yesterday"))] {
			assert!(
				enrollment_list_query(&EnrollmentListParams {
					status: status.map(Into::into),
					since: since.map(Into::into),
					..Default::default()
				})
				.is_err()
			);
		}
		// A cursor lifts the offset cap.
		assert!(
			enrollment_list_query(&EnrollmentListParams {
				cursor: Some("abc".into()),
				page: Some("1000".into()),
				..Default::default()
			})
			.is_ok()
		);
	}

	#[test]
	fn metrics_days_are_1_to_90() {
		let days = |raw: Option<&str>| {
			metrics_days(&MetricsParams {
				days: raw.map(Into::into),
			})
		};
		assert_eq!(days(None).unwrap(), 30);
		assert_eq!(days(Some("90")).unwrap(), 90);
		assert!(days(Some("91")).is_err());
		assert!(days(Some("0")).is_err());
	}

	#[test]
	fn path_ids_are_bounded() {
		assert!(path_id("automation_id", "auto_1").is_ok());
		assert!(path_id("automation_id", &"a".repeat(256)).is_err());
		assert!(path_id("automation_id", "a\nb").is_err());
	}
}
