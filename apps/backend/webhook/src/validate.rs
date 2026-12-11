//! Request validation: JSON bodies, list queries, path ids and the webhook
//! URL.
//!
//! Bodies are deserialized into the typed structs in `models.rs`, then
//! explicit checks cover what types cannot say (lengths, ranges, catalog
//! membership, size caps). Any problem is a 422 whose `errors` point at the
//! field with a JSON pointer (`/events/0`). TypeBox's exact wording is not
//! part of the contract.

use std::{collections::BTreeSet, net::IpAddr};

use reloop_service::{ApiError, error::ApiFieldError};
use reloop_webhook_delivery::ssrf::{IpClass, classify_ip_addr};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
	config::{
		MAX_CUSTOM_HEADER_NAME_LEN, MAX_CUSTOM_HEADER_VALUE_LEN, MAX_CUSTOM_HEADERS, MAX_EVENTS,
		MAX_FILTERING_OPTIONS_BYTES, MAX_OFFSET_WINDOW, MAX_SECRET_LEN, MAX_TRIGGER_PAYLOAD_BYTES,
		MAX_URL_LEN, MIN_SECRET_LEN,
	},
	errors, events,
	models::{CreateWebhookBody, TriggerWebhookBody, UpdateWebhookBody},
};

const NAME_MAX_LENGTH: usize = 255;
const CURSOR_MAX_LENGTH: usize = 512;
const ID_MAX_LENGTH: usize = 255;
const DEFAULT_PAGE_SIZE: u64 = 10;
const MAX_PAGE_SIZE: u64 = 100;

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
}

/// UTF-16 units, as TypeBox `maxLength` counted them.
fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

// ---------------------------------------------------------------- bodies

/// `POST /v1/`.
pub fn create_body(body: Option<&Value>) -> Result<CreateWebhookBody, ApiError> {
	let mut body: CreateWebhookBody = deserialize(body)?;
	let mut problems = Problems::default();
	check_name(&mut problems, "/description", &body.description);
	check_url_shape(&mut problems, &body.url);
	body.events = check_events(&mut problems, &body.events);
	problems.into_result("body", body)
}

/// `PATCH /v1/{webhook_id}`. Every field is optional; an empty body only
/// bumps `updatedAt`, as in TS.
pub fn update_body(body: Option<&Value>) -> Result<UpdateWebhookBody, ApiError> {
	let mut body: UpdateWebhookBody = deserialize(body)?;
	let mut problems = Problems::default();
	if let Some(description) = &body.description {
		check_name(&mut problems, "/description", description);
	}
	if let Some(name) = &body.name {
		check_name(&mut problems, "/name", name);
	}
	if let Some(url) = &body.url {
		check_url_shape(&mut problems, url);
	}
	if let Some(events) = &body.events {
		body.events = Some(check_events(&mut problems, events));
	}
	if let Some(secret) = &body.secret {
		let len = length(secret);
		if !(MIN_SECRET_LEN..=MAX_SECRET_LEN).contains(&len) {
			problems.add(
				"/secret",
				format!("must be {MIN_SECRET_LEN} to {MAX_SECRET_LEN} characters"),
			);
		}
	}
	if let Some(status) = &body.status
		&& !matches!(status.as_str(), "active" | "paused" | "disabled")
	{
		problems.add("/status", "must be one of active, paused, disabled");
	}
	if let Some(headers) = &body.custom_headers {
		check_custom_headers(&mut problems, headers);
	}
	check_int(
		&mut problems,
		"/maxRequestsPerMinute",
		body.max_requests_per_minute,
		1,
		1000,
	);
	check_int(&mut problems, "/maxRetries", body.max_retries, 0, 10);
	check_int(
		&mut problems,
		"/retryBackoffMultiplier",
		body.retry_backoff_multiplier,
		1,
		10,
	);
	if let Some(options) = &body.filtering_options {
		let size = serde_json::to_string(options).map_or(usize::MAX, |s| s.len());
		if size > MAX_FILTERING_OPTIONS_BYTES {
			problems.add(
				"/filteringOptions",
				format!("must be at most {MAX_FILTERING_OPTIONS_BYTES} bytes of JSON"),
			);
		}
	}
	problems.into_result("body", body)
}

/// `POST /v1/trigger`.
pub fn trigger_body(body: Option<&Value>) -> Result<TriggerWebhookBody, ApiError> {
	let body: TriggerWebhookBody = deserialize(body)?;
	let mut problems = Problems::default();
	if !events::is_known_event(&body.event) {
		problems.add("/event", "Invalid event ID provided");
	}
	let size = serde_json::to_string(&body.payload).map_or(usize::MAX, |s| s.len());
	if size > MAX_TRIGGER_PAYLOAD_BYTES {
		problems.add(
			"/payload",
			format!("must be at most {MAX_TRIGGER_PAYLOAD_BYTES} bytes of JSON"),
		);
	}
	problems.into_result("body", body)
}

fn check_name(problems: &mut Problems, path: &str, name: &str) {
	if !(1..=NAME_MAX_LENGTH).contains(&length(name)) {
		problems.add(path, format!("must be 1 to {NAME_MAX_LENGTH} characters"));
	}
}

/// `^https?://.+` plus a length cap. Whether the destination is allowed is
/// [`check_destination`]'s job (400, like TS `invalidUrl`).
fn check_url_shape(problems: &mut Problems, url: &str) {
	// The TS pattern is case-sensitive.
	let shaped = url
		.strip_prefix("https://")
		.or_else(|| url.strip_prefix("http://"))
		.is_some_and(|rest| !rest.is_empty());
	if !shaped {
		problems.add("/url", "Please provide a valid webhook URL");
	} else if url.len() > MAX_URL_LEN {
		problems.add("/url", format!("must be at most {MAX_URL_LEN} characters"));
	}
}

/// At least one, all active, at most [`MAX_EVENTS`]. Duplicates are dropped
/// (first occurrence wins) so the subscription table holds each id once.
fn check_events(problems: &mut Problems, events: &[String]) -> Vec<String> {
	if events.is_empty() {
		problems.add(
			"/events",
			"Please provide at least one valid event ID to subscribe to",
		);
	}
	let mut seen = BTreeSet::new();
	let mut unique = Vec::with_capacity(events.len());
	for (index, event) in events.iter().enumerate() {
		if !events::is_active_event(event) {
			problems.add(
				format!("/events/{index}"),
				"Invalid or inactive event ID provided",
			);
		} else if seen.insert(event.as_str()) {
			unique.push(event.clone());
		}
	}
	if unique.len() > MAX_EVENTS {
		problems.add("/events", format!("must have at most {MAX_EVENTS} entries"));
	}
	unique
}

/// Header names must be valid HTTP tokens and values sendable (no CR/LF or
/// other control characters), or every delivery would fail. Bounded in count
/// and size since they ride on every delivery.
fn check_custom_headers(
	problems: &mut Problems,
	headers: &std::collections::BTreeMap<String, String>,
) {
	if headers.len() > MAX_CUSTOM_HEADERS {
		problems.add(
			"/customHeaders",
			format!("must have at most {MAX_CUSTOM_HEADERS} headers"),
		);
		return;
	}
	for (name, value) in headers {
		let path = format!("/customHeaders/{}", pointer_escape(name));
		let token = !name.is_empty()
			&& name.len() <= MAX_CUSTOM_HEADER_NAME_LEN
			&& name
				.bytes()
				.all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
		if !token {
			problems.add(
				path.clone(),
				format!(
					"header name must be an HTTP token of 1 to {MAX_CUSTOM_HEADER_NAME_LEN} characters"
				),
			);
		}
		if value.len() > MAX_CUSTOM_HEADER_VALUE_LEN
			|| value.chars().any(|c| c.is_control() && c != '\t')
		{
			problems.add(
				path,
				format!(
					"header value must be at most {MAX_CUSTOM_HEADER_VALUE_LEN} bytes without control characters"
				),
			);
		}
	}
}

fn pointer_escape(key: &str) -> String {
	key.replace('~', "~0").replace('/', "~1")
}

/// An integer within `min..=max`. TS took any JSON number and Postgres then
/// refused fractions on the integer column (a 500).
fn check_int(problems: &mut Problems, path: &str, value: Option<f64>, min: i32, max: i32) {
	let Some(value) = value else { return };
	if value.fract() != 0.0 || value < f64::from(min) || value > f64::from(max) {
		problems.add(path, format!("must be an integer from {min} to {max}"));
	}
}

/// Deserializes a JSON body, reporting the first type error at its path.
fn deserialize<T: DeserializeOwned>(body: Option<&Value>) -> Result<T, ApiError> {
	let Some(body) = body.filter(|body| body.is_object()) else {
		return Err(invalid("body", "/", "expected a JSON object"));
	};
	serde_path_to_error::deserialize(body).map_err(|error| {
		let message = error.inner().to_string();
		let mut path = json_pointer(error.path());
		if let Some(field) = message
			.strip_prefix("missing field `")
			.and_then(|rest| rest.split('`').next())
		{
			path = format!("{}/{field}", path.trim_end_matches('/'));
		}
		invalid("body", &path, &message)
	})
}

fn invalid(on: &str, path: &str, message: &str) -> ApiError {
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

// ---------------------------------------------------------------- URL policy

/// Where a webhook may point, checked when it is written. Delivery checks
/// again on every request (DNS can change), so this is about rejecting
/// obviously internal targets early with a clear error.
#[derive(Debug, Clone, Copy)]
pub struct UrlPolicy {
	/// Plain `http`, private IP literals, `localhost` and any port: only
	/// outside production (`NODE_ENV=development|test`).
	pub local_development: bool,
}

/// 400 (`invalidUrl`) unless `url` is an acceptable destination.
pub fn check_destination(url: &str, policy: UrlPolicy) -> Result<(), ApiError> {
	destination_problem(url, policy).map_or(Ok(()), |reason| Err(errors::invalid_url(url, reason)))
}

fn destination_problem(url: &str, policy: UrlPolicy) -> Option<&'static str> {
	let Ok(parsed) = reqwest::Url::parse(url) else {
		return Some("it is not a valid URL.");
	};
	match parsed.scheme() {
		"https" => {}
		"http" if policy.local_development => {}
		"http" => return Some("only https URLs are allowed."),
		_ => return Some("only http(s) URLs are allowed."),
	}
	let Some(host) = parsed.host_str() else {
		return Some("it has no host.");
	};
	let port = parsed.port_or_known_default().unwrap_or(443);
	if !policy.local_development && port != 443 && port != 80 {
		return Some("only ports 443 and 80 are allowed.");
	}
	let bare = host.trim_start_matches('[').trim_end_matches(']');
	if let Ok(ip) = bare.parse::<IpAddr>() {
		return match classify_ip_addr(ip) {
			IpClass::Public => None,
			IpClass::Private if policy.local_development => None,
			IpClass::Private => Some("private network addresses are not allowed."),
			IpClass::Blocked | IpClass::Invalid => Some("this address is not allowed."),
		};
	}
	let lower = host.trim_end_matches('.').to_ascii_lowercase();
	let local_name = lower == "localhost"
		|| lower.ends_with(".localhost")
		|| lower.ends_with(".local")
		|| lower.ends_with(".internal")
		|| !lower.contains('.');
	if local_name && !policy.local_development {
		return Some("local host names are not allowed.");
	}
	None
}

// ---------------------------------------------------------------- queries and ids

/// Raw `GET /v1` and `GET /v1/{id}/deliveries` query parameters.
#[derive(Debug, Default, Deserialize)]
pub struct PageParams {
	cursor: Option<String>,
	page: Option<String>,
	limit: Option<String>,
	status: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageQuery {
	pub cursor: Option<String>,
	pub page: u64,
	pub limit: u64,
	pub status: Option<String>,
}

impl PageQuery {
	/// Rows to skip (0 with a cursor).
	pub fn offset(&self) -> u64 {
		if self.cursor.is_some() {
			0
		} else {
			(self.page - 1) * self.limit
		}
	}
}

const WEBHOOK_STATUSES: [&str; 4] = ["active", "paused", "disabled", "failed"];
const DELIVERY_STATUSES: [&str; 4] = ["pending", "success", "failed", "retrying"];

/// `GET /v1`.
pub fn webhook_list_query(params: PageParams) -> Result<PageQuery, ApiError> {
	page_query(params, &WEBHOOK_STATUSES, false)
}

/// `GET /v1/{webhook_id}/deliveries`; `status=` (empty) means all.
pub fn delivery_list_query(params: PageParams) -> Result<PageQuery, ApiError> {
	page_query(params, &DELIVERY_STATUSES, true)
}

fn page_query(
	params: PageParams,
	statuses: &[&str],
	empty_status_ok: bool,
) -> Result<PageQuery, ApiError> {
	let mut problems = Problems::default();
	let page = parse_number(
		&mut problems,
		"/page",
		params.page.as_deref(),
		1,
		u64::MAX,
		1,
	);
	let limit = parse_number(
		&mut problems,
		"/limit",
		params.limit.as_deref(),
		1,
		MAX_PAGE_SIZE,
		DEFAULT_PAGE_SIZE,
	);
	let cursor = params.cursor.filter(|c| !c.is_empty());
	if cursor
		.as_deref()
		.is_some_and(|c| c.len() > CURSOR_MAX_LENGTH)
	{
		problems.add(
			"/cursor",
			format!("must be at most {CURSOR_MAX_LENGTH} characters"),
		);
	}
	let status = match params.status {
		Some(s) if s.is_empty() && empty_status_ok => None,
		Some(s) if statuses.contains(&s.as_str()) => Some(s),
		Some(_) => {
			problems.add("/status", format!("must be one of {}", statuses.join(", ")));
			None
		}
		None => None,
	};
	let query = problems.into_result(
		"query",
		PageQuery {
			cursor,
			page,
			limit,
			status,
		},
	)?;
	// Deep offsets scan and discard every earlier row.
	if query.cursor.is_none() && query.page.saturating_mul(query.limit) > MAX_OFFSET_WINDOW {
		return Err(errors::offset_too_deep(MAX_OFFSET_WINDOW));
	}
	Ok(query)
}

/// `t.Numeric`: a decimal number within range, else 422; absent → default.
fn parse_number(
	problems: &mut Problems,
	path: &str,
	value: Option<&str>,
	min: u64,
	max: u64,
	default: u64,
) -> u64 {
	let Some(value) = value else { return default };
	match value.trim().parse::<f64>() {
		Ok(n) if n.fract() == 0.0 && n >= min as f64 && n <= max as f64 => n as u64,
		_ => {
			problems.add(path, format!("must be an integer from {min} to {max}"));
			default
		}
	}
}

/// A path id (`webhook_id`, `delivery_id`). Echoed into messages, so bounded
/// and free of control characters.
pub fn path_id(name: &str, id: &str) -> Result<(), ApiError> {
	let mut problems = Problems::default();
	if id.is_empty() || length(id) > ID_MAX_LENGTH || id.chars().any(char::is_control) {
		problems.add(
			format!("/{name}"),
			format!("must be 1 to {ID_MAX_LENGTH} characters without control characters"),
		);
	}
	problems.into_result("path", ())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const PROD: UrlPolicy = UrlPolicy {
		local_development: false,
	};
	const DEV: UrlPolicy = UrlPolicy {
		local_development: true,
	};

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
	fn create_requires_active_events_and_dedupes() {
		let body = create_body(Some(&json!({
			"description": "d", "url": "https://example.com/h",
			"events": ["email.sent", "email.sent", "email.delivered"]
		})))
		.unwrap();
		assert_eq!(body.events, vec!["email.sent", "email.delivered"]);

		let error = create_body(Some(&json!({
			"description": "", "url": "ftp://x", "events": ["domain.list"]
		})))
		.unwrap_err();
		assert_eq!(error.status, 422);
		assert_eq!(paths(error), vec!["/description", "/url", "/events/0"]);

		let error =
			create_body(Some(&json!({"description": "d", "url": "https://x.io"}))).unwrap_err();
		assert_eq!(paths(error), vec!["/events"]);
		assert_eq!(
			paths(
				create_body(Some(
					&json!({"description": "d", "url": "https://x.io", "events": []})
				))
				.unwrap_err()
			),
			vec!["/events"]
		);
		assert_eq!(
			paths(create_body(Some(&json!([1]))).unwrap_err()),
			vec!["/"]
		);
	}

	#[test]
	fn update_checks_ranges_sizes_and_secret_length() {
		assert!(update_body(Some(&json!({}))).is_ok());
		let error = update_body(Some(&json!({
			"secret": "short",
			"status": "failed",
			"maxRetries": 2.5,
			"maxRequestsPerMinute": 0,
			"retryBackoffMultiplier": 11,
			"customHeaders": {"Bad Header": "x", "X-Ok": "a\r\nInjected: 1"},
			"filteringOptions": {"big": "x".repeat(MAX_FILTERING_OPTIONS_BYTES)}
		})))
		.unwrap_err();
		assert_eq!(
			paths(error),
			vec![
				"/secret",
				"/status",
				"/customHeaders/Bad Header",
				"/customHeaders/X-Ok",
				"/maxRequestsPerMinute",
				"/maxRetries",
				"/retryBackoffMultiplier",
				"/filteringOptions",
			]
		);
		let many: serde_json::Map<String, Value> = (0..=MAX_CUSTOM_HEADERS)
			.map(|i| (format!("x-h{i}"), json!("v")))
			.collect();
		assert_eq!(
			paths(update_body(Some(&json!({"customHeaders": many}))).unwrap_err()),
			vec!["/customHeaders"]
		);
		let ok = update_body(Some(
			&json!({"secret": "12345678", "maxRetries": 0, "status": "paused"}),
		));
		assert!(ok.is_ok());
	}

	#[test]
	fn trigger_accepts_known_inactive_events_and_caps_payload() {
		assert!(trigger_body(Some(&json!({"event": "domain.list", "payload": {}}))).is_ok());
		assert_eq!(
			paths(trigger_body(Some(&json!({"event": "nope", "payload": {}}))).unwrap_err()),
			vec!["/event"]
		);
		assert_eq!(
			paths(trigger_body(Some(&json!({"event": "email.sent", "payload": []}))).unwrap_err()),
			vec!["/payload"]
		);
		let big =
			json!({"event": "email.sent", "payload": {"x": "y".repeat(MAX_TRIGGER_PAYLOAD_BYTES)}});
		assert_eq!(
			paths(trigger_body(Some(&big)).unwrap_err()),
			vec!["/payload"]
		);
	}

	#[test]
	fn destinations_follow_the_ssrf_classifier() {
		for url in [
			"https://example.com/hook",
			"https://example.com:443/hook",
			"http://example.com/hook",
			"https://8.8.8.8/x",
		] {
			let policy = if url.starts_with("http:") { DEV } else { PROD };
			assert!(check_destination(url, policy).is_ok(), "{url}");
		}
		for url in [
			"http://example.com/hook",
			"https://example.com:6379/",
			"https://127.0.0.1/",
			"https://10.0.0.1/",
			"https://169.254.169.254/latest",
			"https://[::ffff:169.254.169.254]/",
			"https://[::ffff:7f00:1]/",
			"https://[64:ff9b::a9fe:a9fe]/",
			"https://0x7f.1/",
			"https://2130706433/",
			"https://localhost/",
			"https://metadata.google.internal/",
			"https://intranet/",
			"https://user@[fe80::1]/",
		] {
			let error = check_destination(url, PROD).unwrap_err();
			assert_eq!(error.status, 400, "{url}");
			assert_eq!(error.body.message, "Invalid webhook URL format");
		}
		// Development allows local targets but never metadata.
		assert!(check_destination("http://localhost:3000/h", DEV).is_ok());
		assert!(check_destination("http://192.168.1.5:8080/h", DEV).is_ok());
		assert!(check_destination("http://169.254.169.254/", DEV).is_err());
	}

	#[test]
	fn page_queries_default_validate_and_cap_offsets() {
		let q = webhook_list_query(PageParams::default()).unwrap();
		assert_eq!((q.page, q.limit, q.offset()), (1, 10, 0));
		let q = webhook_list_query(PageParams {
			page: Some("3".into()),
			limit: Some("20".into()),
			status: Some("paused".into()),
			..Default::default()
		})
		.unwrap();
		assert_eq!((q.offset(), q.status.as_deref()), (40, Some("paused")));
		assert!(
			webhook_list_query(PageParams {
				limit: Some("101".into()),
				..Default::default()
			})
			.is_err()
		);
		assert!(
			webhook_list_query(PageParams {
				status: Some("".into()),
				..Default::default()
			})
			.is_err()
		);
		assert_eq!(
			delivery_list_query(PageParams {
				status: Some("".into()),
				..Default::default()
			})
			.unwrap()
			.status,
			None
		);
		let deep = webhook_list_query(PageParams {
			page: Some("1001".into()),
			limit: Some("10".into()),
			..Default::default()
		})
		.unwrap_err();
		assert_eq!(deep.status, 422);
		// A cursor ignores page, so the cap does not apply.
		assert!(
			webhook_list_query(PageParams {
				page: Some("100000".into()),
				cursor: Some("abc".into()),
				..Default::default()
			})
			.is_ok()
		);
	}

	#[test]
	fn path_ids_are_bounded() {
		assert!(path_id("webhook_id", "wh_abc").is_ok());
		assert!(path_id("webhook_id", &"x".repeat(256)).is_err());
		assert!(path_id("webhook_id", "wh\n").is_err());
	}
}
