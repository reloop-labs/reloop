//! What every contacts CRUD handler shares (contacts, suppressions,
//! properties, groups, channels):
//!
//! - [`Call`]: one request's JSON body, its per-route limit headers and its
//!   audit entry (`log.created`), in the shape `utils/audit-log.ts` publishes;
//! - [`Problems`] and the field readers: TypeBox-like body and query checks
//!   that answer 422 with JSON-pointer paths;
//! - JavaScript number and timestamp formatting, so responses match the
//!   TypeScript service byte for byte;
//! - the `contact.*` bus subjects and webhook event ids.

use std::sync::LazyLock;

use axum::{
	Json,
	http::{HeaderName, HeaderValue, StatusCode},
	response::{IntoResponse, Response},
};
use chrono::{NaiveDateTime, SecondsFormat, SubsecRound, Utc};
use regex::Regex;
use reloop_service::{
	ApiError, ApiResult,
	audit::{AuditEntry, AuditResource, Outcome, RequestInfo},
	auth::AuthContext,
	bus::events::LOG_CREATED,
	email_address::js_length,
	error::ApiFieldError,
	middleware::route_limit::{RouteLimit, check_route_limit},
};
use serde::Serialize;
use serde_json::{Map, Number, Value};

use super::field_changes::FieldChange;
use crate::state::AppState;

// ── Bus subjects (`BusEvent` in @reloop/bus) ────────────────────────────────

/// `contact.*` and `contact.group.*` (`BusEvent` in @reloop/bus).
pub use reloop_service::bus::events as bus_events;

/// The `event` field of responses (`@reloop/webhook-events` ids).
pub mod webhook_events {
	pub const CONTACT_CREATE: &str = "contact.create";
	pub const CONTACT_UPDATE: &str = "contact.update";
	pub const CONTACT_DELETE: &str = "contact.delete";
	pub const CONTACT_LIST: &str = "contact.list";
	pub const CONTACT_SUBSCRIPTION_ACTIVITY: &str = "contact.subscription_activity";
	pub const GROUP_CREATE: &str = "contact.group.create";
	pub const GROUP_UPDATE: &str = "contact.group.update";
	pub const GROUP_DELETE: &str = "contact.group.delete";
	pub const GROUP_LIST: &str = "contact.group.list";
	pub const CHANNEL_CREATE: &str = "contact.channel.create";
	pub const CHANNEL_UPDATE: &str = "contact.channel.update";
	pub const CHANNEL_DELETE: &str = "contact.channel.delete";
	pub const CHANNEL_LIST: &str = "contact.channel.list";
	pub const PROPERTY_CREATE: &str = "contact.property.create";
	pub const PROPERTY_UPDATE: &str = "contact.property.update";
	pub const PROPERTY_DELETE: &str = "contact.property.delete";
	pub const PROPERTY_LIST: &str = "contact.property.list";
}

/// `{organizationId, contactId, email, firstName, lastName, status}`, the
/// payload of every `contact.*` lifecycle event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecyclePayload {
	pub organization_id: String,
	pub contact_id: String,
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: String,
}

/// Publishes after the transaction committed; a failure is only logged,
/// as in TS (`bus.publish(...).catch(log.error)`).
pub async fn publish<T: Serialize>(state: &AppState, subject: &str, payload: &T) {
	if let Err(error) = state.bus.publish(subject, payload).await {
		tracing::error!(subject, error = %format!("{error:#}"), "Failed to publish contacts event");
	}
}

// ── Environment ─────────────────────────────────────────────────────────────

/// `NODE_ENV`, read once. The TS route limiter is off in development and the
/// audit entry's `environment` is `production` only in production.
static NODE_ENV: LazyLock<String> = LazyLock::new(|| std::env::var("NODE_ENV").unwrap_or_default());

fn is_development() -> bool {
	NODE_ENV.as_str() == "development"
}

fn environment() -> &'static str {
	if NODE_ENV.as_str() == "production" {
		"production"
	} else {
		"development"
	}
}

// ── Time ────────────────────────────────────────────────────────────────────

/// `new Date()` as stored: UTC wall time with millisecond precision.
pub fn now() -> NaiveDateTime {
	Utc::now().naive_utc().trunc_subsecs(3)
}

/// `Date.prototype.toISOString()`.
pub fn iso(at: &NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn iso_opt(at: &Option<NaiveDateTime>) -> Option<String> {
	at.as_ref().map(iso)
}

// ── JavaScript numbers ──────────────────────────────────────────────────────

/// `String(n)` (Number::toString) for a finite or non-finite double.
pub fn js_number_string(n: f64) -> String {
	if n.is_nan() {
		return "NaN".into();
	}
	if n.is_infinite() {
		return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
	}
	if n == 0.0 {
		return "0".into();
	}
	let sign = if n < 0.0 { "-" } else { "" };
	// `{:e}` prints the shortest round-tripping digits, like JS.
	let scientific = format!("{:e}", n.abs());
	let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
	let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
	let exponent: i64 = exponent.parse().unwrap_or(0);
	let k = digits.len() as i64;
	let point = exponent + 1;
	let body = if k <= point && point <= 21 {
		format!("{digits}{}", "0".repeat((point - k) as usize))
	} else if 0 < point && point <= 21 {
		let (int, frac) = digits.split_at(point as usize);
		format!("{int}.{frac}")
	} else if -6 < point && point <= 0 {
		format!("0.{}{digits}", "0".repeat((-point) as usize))
	} else {
		let exp_sign = if point - 1 < 0 { "-" } else { "+" };
		let (first, rest) = digits.split_at(1);
		let rest = if rest.is_empty() {
			String::new()
		} else {
			format!(".{rest}")
		};
		format!("{first}{rest}e{exp_sign}{}", (point - 1).abs())
	};
	format!("{sign}{body}")
}

/// `Number(text)` as JSON, as `JSON.stringify` writes it: integers without
/// a fraction, `null` for NaN (unparseable text).
pub fn js_number_json(text: &str) -> Value {
	let trimmed = text.trim();
	let parsed = if trimmed.is_empty() {
		Some(0.0)
	} else {
		trimmed.parse::<f64>().ok().filter(|n| n.is_finite())
	};
	match parsed {
		Some(n) => js_f64_json(n),
		None => Value::Null,
	}
}

fn js_f64_json(n: f64) -> Value {
	if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
		Value::Number(Number::from(n as i64))
	} else {
		Number::from_f64(n).map_or(Value::Null, Value::Number)
	}
}

// ── Validation ──────────────────────────────────────────────────────────────

/// Problems found so far, reported together as one 422.
#[derive(Default)]
pub struct Problems(Vec<ApiFieldError>);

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

	pub fn len(&self) -> usize {
		self.0.len()
	}

	/// `on` names what was invalid in the error's `why` ("body", "query").
	pub fn finish<T>(self, on: &str, value: T) -> ApiResult<T> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation(on, self.0))
		}
	}
}

/// The JSON object body, or a 422 at `/`.
pub fn body_object(body: Option<&Value>) -> ApiResult<&Map<String, Value>> {
	match body {
		Some(Value::Object(map)) => Ok(map),
		_ => {
			let mut problems = Problems::default();
			problems.add("/", "expected a JSON object");
			Err(ApiError::validation("body", problems.0))
		}
	}
}

/// Length bounds in UTF-16 units, as TypeBox counts them.
#[derive(Clone, Copy)]
pub struct Len {
	pub min: usize,
	pub max: Option<usize>,
}

impl Len {
	pub const ANY: Len = Len { min: 0, max: None };

	pub const fn max(max: usize) -> Len {
		Len {
			min: 0,
			max: Some(max),
		}
	}

	pub const fn between(min: usize, max: usize) -> Len {
		Len {
			min,
			max: Some(max),
		}
	}

	fn check(&self, problems: &mut Problems, path: &str, value: &str) -> bool {
		let length = js_length(value);
		if length < self.min || self.max.is_some_and(|max| length > max) {
			let message = match (self.min, self.max) {
				(0, Some(max)) => format!("must be at most {max} characters"),
				(min, Some(max)) => format!("must be {min} to {max} characters"),
				(min, None) => format!("must be at least {min} characters"),
			};
			problems.add(path, message);
			return false;
		}
		true
	}
}

/// An optional string field: absent is `None`; `null` or another type is a
/// problem (TypeBox `t.Optional(t.String())`).
pub fn opt_string(
	problems: &mut Problems,
	map: &Map<String, Value>,
	field: &str,
	len: Len,
) -> Option<String> {
	let path = format!("/{field}");
	match map.get(field)? {
		Value::String(text) => len.check(problems, &path, text).then(|| text.clone()),
		_ => {
			problems.add(path, "must be a string");
			None
		}
	}
}

/// A required string field.
pub fn req_string(
	problems: &mut Problems,
	map: &Map<String, Value>,
	field: &str,
	len: Len,
) -> Option<String> {
	if !map.contains_key(field) {
		problems.add(format!("/{field}"), "is required");
		return None;
	}
	opt_string(problems, map, field, len)
}

/// An optional field that must be one of `allowed`.
pub fn opt_enum(
	problems: &mut Problems,
	map: &Map<String, Value>,
	field: &str,
	allowed: &[&'static str],
) -> Option<&'static str> {
	let value = map.get(field)?;
	let found = value
		.as_str()
		.and_then(|text| allowed.iter().find(|a| **a == text).copied());
	if found.is_none() {
		problems.add(
			format!("/{field}"),
			format!("must be one of: {}", allowed.join(", ")),
		);
	}
	found
}

/// A required field that must be one of `allowed`.
pub fn req_enum(
	problems: &mut Problems,
	map: &Map<String, Value>,
	field: &str,
	allowed: &[&'static str],
) -> Option<&'static str> {
	if !map.contains_key(field) {
		problems.add(format!("/{field}"), "is required");
		return None;
	}
	opt_enum(problems, map, field, allowed)
}

/// An optional email field matching the models' loose pattern.
pub fn opt_email(
	problems: &mut Problems,
	map: &Map<String, Value>,
	field: &str,
	max: Option<usize>,
) -> Option<String> {
	let len = Len { min: 0, max };
	let email = opt_string(problems, map, field, len)?;
	if !reloop_service::email_address::is_valid(&email) {
		problems.add(format!("/{field}"), "must be an email address");
		return None;
	}
	Some(email)
}

/// Query string parameters, first value wins.
pub struct QueryParams(Vec<(String, String)>);

impl QueryParams {
	pub fn new(pairs: Vec<(String, String)>) -> Self {
		Self(pairs)
	}

	pub fn get(&self, name: &str) -> Option<&str> {
		self.0
			.iter()
			.find(|(key, _)| key == name)
			.map(|(_, value)| value.as_str())
	}
}

/// A whole number in `min..=max`, or `default` when absent (TypeBox
/// `t.Number` coerced from the query string). Fractions are refused, since
/// they cannot be a LIMIT or OFFSET.
pub fn query_whole_number(
	problems: &mut Problems,
	query: &QueryParams,
	name: &str,
	min: i64,
	max: Option<i64>,
	default: i64,
) -> i64 {
	let Some(raw) = query.get(name) else {
		return default;
	};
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
			problems.add(
				format!("/{name}"),
				format!("must be a whole number {range}"),
			);
			default
		}
	}
}

/// The shared `cursor` parameter (`cursorQuery`: at most 512 characters).
pub fn query_cursor(problems: &mut Problems, query: &QueryParams) -> Option<String> {
	let cursor = query.get("cursor")?;
	if js_length(cursor) > 512 {
		problems.add("/cursor", "must be at most 512 characters");
		return None;
	}
	Some(cursor.to_string())
}

/// Offset pagination stops here; deeper pages must use `cursor`. TS had no
/// cap (port-plan §5.9); this one only refuses pages no UI reaches, and
/// bounds the rows Postgres scans and discards for one request.
pub const MAX_OFFSET_ROWS: i64 = 100_000;

pub fn check_offset(problems: &mut Problems, page: i64, limit: i64) {
	if (page - 1).saturating_mul(limit) > MAX_OFFSET_ROWS {
		problems.add(
			"/page",
			format!(
				"page × limit may not pass {MAX_OFFSET_ROWS} rows; paginate with cursor (nextCursor) instead"
			),
		);
	}
}

/// `LIKE` pattern for "contains `term`", with `%`, `_` and `\` escaped (use
/// with `ESCAPE '\'`).
pub fn contains_pattern(term: &str) -> String {
	let mut escaped = String::with_capacity(term.len() + 2);
	escaped.push('%');
	for c in term.chars() {
		if matches!(c, '%' | '_' | '\\') {
			escaped.push('\\');
		}
		escaped.push(c);
	}
	escaped.push('%');
	escaped
}

/// Search terms are matched with ILIKE against unindexed text; bound them.
pub const MAX_SEARCH_LENGTH: usize = 255;

pub fn query_search(problems: &mut Problems, query: &QueryParams) -> Option<String> {
	let search = query.get("search")?;
	if js_length(search) > MAX_SEARCH_LENGTH {
		problems.add(
			"/search",
			format!("must be at most {MAX_SEARCH_LENGTH} characters"),
		);
		return None;
	}
	// `query.search ? ... : undefined`: an empty term filters nothing.
	(!search.is_empty()).then(|| search.to_string())
}

/// `API key not allowed to access contacts` (the TS `fullAccess` macro's
/// wording; keep the two in sync).
pub const RESTRICTED_ACTION: &str = "access contacts";

// ── Audit ───────────────────────────────────────────────────────────────────

/// What a route audits: `resourceType` and `action` of `auditLogHook`.
#[derive(Clone, Copy)]
pub struct Audit {
	pub resource: &'static AuditResource,
	pub action: &'static str,
	/// `successStatus` (the TS routes declared 201 for creates even though
	/// they answer 200; any 2xx counts as success either way).
	pub success_status: u16,
}

const fn resource(resource_type: &'static str) -> AuditResource {
	AuditResource {
		resource_type,
		label: resource_type,
		service: "contacts",
		// Never matches: the TS URL fallback matches several prefixes, so it
		// is applied after the shared payload is built (`resource_id_in_url`).
		id_prefix: "\u{0}",
		drop_response_fields: &[],
		secret_fields: &[],
		header_map_fields: &[],
	}
}

pub static CONTACT: AuditResource = resource("contact");
pub static PROPERTY: AuditResource = resource("property");
pub static GROUP: AuditResource = resource("group");
pub static CHANNEL: AuditResource = resource("channel");

/// `request.url.match(/\/(con|cont|prop|grp|channel)_[a-zA-Z0-9]+/)`.
static ID_IN_URL: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"/(?:con|cont|prop|grp|channel)_[a-zA-Z0-9]+").unwrap());

fn resource_id_in_url(url: &str) -> Option<String> {
	ID_IN_URL.find(url).map(|m| m.as_str()[1..].to_string())
}

/// A successful body plus the field-level changes the TS controllers
/// attached for the audit entry (`attachAuditChanges`).
pub struct Audited<T> {
	pub body: T,
	pub changes: Vec<FieldChange>,
}

impl<T> Audited<T> {
	pub fn new(body: T) -> Self {
		Self {
			body,
			changes: Vec::new(),
		}
	}

	pub fn with_changes(body: T, changes: Vec<FieldChange>) -> Self {
		Self { body, changes }
	}
}

impl<T: Serialize> Audited<T> {
	fn metadata(&self) -> Value {
		let mut metadata = serde_json::to_value(&self.body).unwrap_or(Value::Null);
		if let Value::Object(map) = &mut metadata
			&& !self.changes.is_empty()
		{
			map.insert(
				"changes".into(),
				serde_json::to_value(&self.changes).unwrap_or(Value::Null),
			);
		}
		metadata
	}
}

/// One request: its caller, the limit headers to send and what the audit
/// entry needs.
pub struct Call<'a> {
	pub state: &'a AppState,
	pub ctx: &'a AuthContext,
	request: RequestInfo,
	limit_headers: Vec<(&'static str, String)>,
	/// The parsed JSON body, recorded in the audit entry.
	body: Option<Value>,
}

impl<'a> Call<'a> {
	pub fn new(state: &'a AppState, ctx: &'a AuthContext, request: RequestInfo) -> Self {
		Self {
			state,
			ctx,
			request,
			limit_headers: Vec::new(),
			body: None,
		}
	}

	/// `Auth` guarantees an organization.
	pub fn org(&self) -> &'a str {
		self.ctx.organization_id.as_deref().unwrap_or_default()
	}

	pub fn user_id(&self) -> &'a str {
		&self.ctx.user_id
	}

	/// The request body as JSON. Malformed JSON is a 400; a body that is not
	/// JSON (another content type, or none) is `None` and fails validation.
	pub fn json_body(&mut self, bytes: &[u8]) -> ApiResult<Option<Value>> {
		let declared_json = match self.request.content_type.as_deref() {
			Some(content_type) => content_type.to_ascii_lowercase().contains("json"),
			None => !bytes.is_empty(),
		};
		if !declared_json || bytes.is_empty() {
			return Ok(None);
		}
		let value: Value = serde_json::from_slice(bytes).map_err(|_| ApiError::malformed_body())?;
		self.body = Some(value.clone());
		Ok(Some(value))
	}

	/// 403 for an API key restricted to some domains or addresses
	/// (`api_key_scope`): contacts are the whole organization's audience,
	/// which such a key may neither read nor change. Sessions, OAuth and
	/// unrestricted keys pass; only API keys cost a query.
	pub async fn require_full_access(&self) -> ApiResult<()> {
		let scope = reloop_service::scope::for_caller(&self.state.db, self.ctx)
			.await
			.map_err(super::errors::database)?;
		if scope.is_restricted() {
			return Err(crate::errors::restricted_key(RESTRICTED_ACTION));
		}
		Ok(())
	}

	/// The TS `rateLimitPlugin`: `rate-limit:mgmt:<namespace>:<organizationId>`,
	/// off when `NODE_ENV=development`. 429 when over.
	pub async fn limit(&mut self, limit: &RouteLimit) -> ApiResult<()> {
		if is_development() {
			return Ok(());
		}
		let key = format!("rate-limit:mgmt:{}:{}", limit.namespace, self.org());
		let outcome = check_route_limit(&self.state.redis, &key, limit).await;
		self.limit_headers = outcome.headers(limit);
		if outcome.limited {
			return Err(outcome.error(limit));
		}
		Ok(())
	}

	/// The response for a read (always 200, like every TS CRUD route).
	pub fn respond<T: Serialize>(self, result: ApiResult<T>) -> Response {
		let response = match result {
			Ok(value) => (StatusCode::OK, Json(value)).into_response(),
			Err(error) => error.into_response(),
		};
		self.with_limit_headers(response)
	}

	/// The response for a change, publishing an audit entry whether it
	/// succeeded or not.
	pub fn respond_audited<T: Serialize>(
		self,
		audit: Audit,
		result: ApiResult<Audited<T>>,
	) -> Response {
		let response = match result {
			Ok(audited) => {
				let metadata = audited.metadata();
				let body = audited.body;
				self.audit(audit, 200, Outcome::Success(metadata));
				(StatusCode::OK, Json(body)).into_response()
			}
			Err(error) => {
				self.audit(audit, error.status.as_u16(), Outcome::Failure(&error.body));
				error.into_response()
			}
		};
		self.with_limit_headers(response)
	}

	fn with_limit_headers(self, mut response: Response) -> Response {
		let headers = response.headers_mut();
		for (name, value) in self.limit_headers {
			if let Ok(value) = HeaderValue::from_str(&value) {
				headers.insert(HeaderName::from_static(name), value);
			}
		}
		response
	}

	/// An audit entry for one change of a request that makes many, with its
	/// part of the body.
	pub fn audit_one<T: Serialize>(&mut self, audit: Audit, body: &Value, audited: Audited<T>) {
		self.body = Some(body.clone());
		self.audit(audit, 200, Outcome::Success(audited.metadata()));
	}

	fn audit(&self, audit: Audit, status: u16, outcome: Outcome) {
		let contact_id = match &outcome {
			Outcome::Success(Value::Object(map)) if !map.contains_key("id") => map
				.get("contact")
				.and_then(|contact| contact.get("id"))
				.and_then(Value::as_str)
				.map(str::to_string),
			_ => None,
		};
		let mut payload = reloop_service::audit::payload(&AuditEntry {
			resource: audit.resource,
			action: audit.action,
			success_status: audit.success_status,
			status,
			outcome,
			ctx: self.ctx,
			request: &self.request,
			request_body: self.body.as_ref(),
			environment: environment(),
		});
		if let Value::Object(map) = &mut payload
			&& !map.contains_key("resource_id")
		{
			let url = map
				.get("requestDetails")
				.and_then(|d| d.get("endpoint"))
				.and_then(Value::as_str)
				.unwrap_or_default();
			let resource_id = contact_id.or_else(|| resource_id_in_url(url));
			if let Some(resource_id) = resource_id {
				// After `resource_type`, where the TS payload had it.
				let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
				for (key, value) in entries {
					let after_type = key == "resource_type";
					map.insert(key, value);
					if after_type {
						map.insert("resource_id".into(), Value::String(resource_id.clone()));
					}
				}
			}
		}
		let bus = self.state.bus.clone();
		tokio::spawn(async move {
			if let Err(error) = bus.publish(LOG_CREATED, &payload).await {
				tracing::error!(error = %format!("{error:#}"), "Audit log publish failed");
			}
		});
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn numbers_print_like_javascript() {
		for (n, text) in [
			(0.0, "0"),
			(-0.0, "0"),
			(1.0, "1"),
			(-42.0, "-42"),
			(0.1, "0.1"),
			(1.5e-7, "1.5e-7"),
			(0.000001, "0.000001"),
			(123456789012345680000.0, "123456789012345680000"),
			(1e21, "1e+21"),
			(1.25e22, "1.25e+22"),
			(2.71, "2.71"),
			(f64::NAN, "NaN"),
			(f64::INFINITY, "Infinity"),
		] {
			assert_eq!(js_number_string(n), text, "{n}");
		}
	}

	#[test]
	fn stored_numbers_come_back_as_json_numbers() {
		assert_eq!(js_number_json("5"), json!(5));
		assert_eq!(js_number_json("2.5"), json!(2.5));
		assert_eq!(js_number_json("-3"), json!(-3));
		assert_eq!(js_number_json(""), json!(0));
		assert_eq!(js_number_json("abc"), Value::Null);
		assert_eq!(js_number_json("1e+21").as_f64(), Some(1e21));
		assert!(js_number_json("7").is_i64());
	}

	#[test]
	fn like_patterns_are_escaped() {
		assert_eq!(contains_pattern("a%b_c\\d"), "%a\\%b\\_c\\\\d%");
		assert_eq!(contains_pattern(""), "%%");
	}

	#[test]
	fn ids_in_urls_follow_the_ts_regex() {
		assert_eq!(
			resource_id_in_url("http://h/api/contacts/v1/con_abc123?x=1").as_deref(),
			Some("con_abc123")
		);
		assert_eq!(
			resource_id_in_url("http://h/api/contacts/cont_9").as_deref(),
			Some("cont_9")
		);
		assert_eq!(
			resource_id_in_url("http://h/api/contacts/v1/channel/channel_x1").as_deref(),
			Some("channel_x1")
		);
		// Real property and channel ids (cp_, chn_) never matched in TS.
		assert_eq!(
			resource_id_in_url("http://h/api/contacts/v1/properties/cp_1"),
			None
		);
		assert_eq!(
			resource_id_in_url("http://h/api/contacts/v1/channels/chn_1"),
			None
		);
	}

	#[test]
	fn offsets_are_capped() {
		let mut problems = Problems::default();
		check_offset(&mut problems, 1001, 100);
		assert!(problems.is_empty());
		check_offset(&mut problems, 1002, 100);
		assert!(!problems.is_empty());
	}

	#[test]
	fn string_fields_are_typed_and_bounded() {
		let body = json!({"a": "x", "b": null, "c": 5, "d": "toolong"});
		let map = body.as_object().unwrap();
		let mut problems = Problems::default();
		assert_eq!(
			opt_string(&mut problems, map, "a", Len::ANY).as_deref(),
			Some("x")
		);
		assert_eq!(opt_string(&mut problems, map, "missing", Len::ANY), None);
		assert!(problems.is_empty());
		assert_eq!(opt_string(&mut problems, map, "b", Len::ANY), None);
		assert_eq!(opt_string(&mut problems, map, "c", Len::ANY), None);
		assert_eq!(opt_string(&mut problems, map, "d", Len::max(3)), None);
		assert_eq!(req_string(&mut problems, map, "missing", Len::ANY), None);
		let paths: Vec<String> = problems.0.iter().map(|p| p.path.clone()).collect();
		assert_eq!(paths, ["/b", "/c", "/d", "/missing"]);
	}
}
