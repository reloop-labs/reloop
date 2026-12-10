//! Request validation: every query string, the ids in paths and the
//! onboarding body.
//!
//! Query strings are deserialized into the raw `*Params` structs (all
//! strings), then checked into typed queries with defaults applied. Every
//! problem is a 422 whose `errors` point at the field (`/limit`,
//! `/start_date`), as `apiErrorsPlugin` reported TypeBox failures. Free text
//! and ids are length-capped.

use std::sync::LazyLock;

use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use regex::Regex;
use reloop_service::{ApiError, error::ApiFieldError};
use serde::Deserialize;
use serde_json::Value;

/// Ids and short filters.
pub const ID_MAX_LENGTH: usize = 255;
/// `search` and partial-match filters.
pub const SEARCH_MAX_LENGTH: usize = 500;
/// `GET /v1/list`'s `search`, which also scans `metadata::text`: an
/// unindexed substring match whose cost grows with the term.
pub const LOG_SEARCH_MAX_LENGTH: usize = 200;
/// A recipient address (RFC 5321 path limit plus headroom).
pub const EMAIL_MAX_LENGTH: usize = 320;
pub const CURSOR_MAX_LENGTH: usize = 512;
pub const TIME_ZONE_MAX_LENGTH: usize = 64;
pub const API_KEY_MAX_LENGTH: usize = 512;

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

	/// `on` names what was invalid in the error's `why` ("query", "path").
	pub fn into_result<T>(self, on: &str, value: T) -> Result<T, ApiError> {
		if self.0.is_empty() {
			Ok(value)
		} else {
			Err(ApiError::validation(on, self.0))
		}
	}
}

/// Lengths in UTF-16 units, as TypeBox's `maxLength` counted them.
fn length(text: &str) -> usize {
	text.encode_utf16().count()
}

fn check_max_length(problems: &mut Problems, path: &str, value: Option<&str>, max: usize) {
	if value.is_some_and(|value| length(value) > max) {
		problems.add(path, format!("must be at most {max} characters"));
	}
}

/// A bounded string: at most `max` UTF-16 units, no control characters.
fn check_text(problems: &mut Problems, path: &str, value: Option<&str>, max: usize) {
	check_max_length(problems, path, value, max);
	if value.is_some_and(|value| value.chars().any(char::is_control)) {
		problems.add(path, "must not contain control characters");
	}
}

/// A value from a fixed list (TypeBox `t.Union` of literals).
fn check_one_of<'a>(
	problems: &mut Problems,
	path: &str,
	value: Option<&'a str>,
	allowed: &[&str],
) -> Option<&'a str> {
	let value = value?;
	if allowed.contains(&value) {
		Some(value)
	} else {
		problems.add(path, format!("must be one of: {}", allowed.join(", ")));
		None
	}
}

/// A whole number in `min..=max`, or `default` when absent. `2.0` is
/// accepted; `1.5` is not, since it cannot be a LIMIT or OFFSET.
fn whole_number(
	problems: &mut Problems,
	path: &str,
	raw: Option<&str>,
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
		Some(n) if in_range(n) && n <= i64::MAX as f64 => n as i64,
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

static TIME: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(r"(?i)^(\d\d):(\d\d):(\d\d)(\.\d+)?(z|([+-])(\d\d)(?::?(\d\d))?)$").unwrap()
});

/// An ISO 8601 date-time with a zone, as TypeBox's `date-time` format (with
/// Elysia's strict time zone) accepts it, converted to UTC with millisecond
/// precision like `new Date(value)`. A date alone (`2026-12-05`) is UTC
/// midnight, as `new Date("2026-12-05")` reads it.
pub fn parse_date_time(value: &str) -> Option<DateTime<Utc>> {
	if let Some(date) = parse_date_only(value) {
		return Some(date.and_time(NaiveTime::MIN).and_utc());
	}
	let separator = value.find(['T', 't', ' '])?;
	let (date, time) = (&value[..separator], &value[separator + 1..]);
	if date.len() != 10 || date.as_bytes()[4] != b'-' || date.as_bytes()[7] != b'-' {
		return None;
	}
	let date = NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
	let captures = TIME.captures(time)?;
	let number = |index: usize| -> Option<u32> { captures.get(index)?.as_str().parse().ok() };
	let (hour, minute, second) = (number(1)?, number(2)?, number(3)?);
	let millis = captures.get(4).map_or(0, |fraction| {
		let digits = &fraction.as_str()[1..];
		let padded = format!("{digits:0<3}");
		padded[..3].parse::<u32>().unwrap_or(0)
	});
	let offset_minutes = match captures.get(6) {
		None => 0,
		Some(sign) => {
			let hours = number(7)? as i64;
			let minutes = captures
				.get(8)
				.map_or(Some(0), |m| m.as_str().parse::<i64>().ok())?;
			if hours > 23 || minutes > 59 {
				return None;
			}
			let total = hours * 60 + minutes;
			if sign.as_str() == "-" { -total } else { total }
		}
	};
	// A leap second (23:59:60 UTC) is accepted by the format; JavaScript
	// reads it as the next minute.
	let leap = second == 60;
	if hour > 23 || minute > 59 || second > 60 {
		return None;
	}
	let time = NaiveTime::from_hms_milli_opt(hour, minute, if leap { 59 } else { second }, millis)?;
	let local = date.and_time(time) + Duration::seconds(i64::from(leap));
	Some((local - Duration::minutes(offset_minutes)).and_utc())
}

/// `YYYY-MM-DD`, exactly.
fn parse_date_only(value: &str) -> Option<NaiveDate> {
	let bytes = value.as_bytes();
	if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
		return None;
	}
	NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}

fn date_time(problems: &mut Problems, path: &str, raw: Option<&str>) -> Option<DateTime<Utc>> {
	let raw = raw?;
	let parsed = parse_date_time(raw);
	if parsed.is_none() {
		problems.add(
			path,
			"must be an ISO 8601 date (YYYY-MM-DD) or date-time with a time zone",
		);
	}
	parsed
}

/// `Some` unless absent or empty: the TypeScript filters were `if (value)`.
fn non_empty(value: Option<String>) -> Option<String> {
	value.filter(|value| !value.is_empty())
}

/// A path id: non-empty, bounded, printable.
pub fn path_id(name: &str, id: &str) -> Result<(), ApiError> {
	let mut problems = Problems::default();
	let path = format!("/{name}");
	if id.is_empty() {
		problems.add(&path, "must not be empty");
	}
	check_text(&mut problems, &path, Some(id), ID_MAX_LENGTH);
	problems.into_result("path", ())
}

/// 422 for a query string that did not deserialize (a repeated key).
pub fn malformed_query() -> ApiError {
	ApiError::validation("query", Vec::new())
}

// ─── GET /v1/list ──────────────────────────────────────────────────────

pub const LOG_LEVELS: [&str; 5] = ["debug", "info", "warn", "error", "fatal"];
pub const ACTOR_TYPES: [&str; 3] = ["user", "api_key", "system"];
pub const ENVIRONMENTS: [&str; 3] = ["production", "development", "test"];

#[derive(Debug, Default, Deserialize)]
pub struct ListLogsParams {
	pub cursor: Option<String>,
	pub level: Option<String>,
	pub event: Option<String>,
	pub status_code: Option<String>,
	pub search: Option<String>,
	/// Accepted and ignored: logs are always the caller's organization's.
	pub organization_id: Option<String>,
	pub start_date: Option<String>,
	pub end_date: Option<String>,
	pub limit: Option<String>,
	pub page: Option<String>,
	pub service: Option<String>,
	pub action: Option<String>,
	pub resource_type: Option<String>,
	pub resource_id: Option<String>,
	pub actor_type: Option<String>,
	pub actor_id: Option<String>,
	pub environment: Option<String>,
}

/// One `status_code` filter term.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusFilter {
	/// `successes`: 200..400
	Successes,
	/// `errors`: 400 and above
	Errors,
	Exact(i64),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListLogsQuery {
	pub cursor: Option<String>,
	pub level: Option<String>,
	pub event: Option<String>,
	/// Empty when no term was usable (no filter, as in TypeScript).
	pub status_codes: Vec<StatusFilter>,
	pub search: Option<String>,
	pub start_date: Option<DateTime<Utc>>,
	pub end_date: Option<DateTime<Utc>>,
	pub limit: i64,
	pub page: i64,
	pub service: Option<String>,
	pub action: Option<String>,
	pub resource_type: Option<String>,
	pub resource_id: Option<String>,
	pub actor_type: Option<String>,
	pub actor_id: Option<String>,
	pub environment: Option<String>,
}

/// `Number.parseInt(value, 10)`: leading whitespace, a sign, then digits;
/// anything after the digits is ignored.
pub fn js_parse_int(value: &str) -> Option<i64> {
	let value = value.trim_start();
	let (negative, digits) = match value.as_bytes().first() {
		Some(b'-') => (true, &value[1..]),
		Some(b'+') => (false, &value[1..]),
		_ => (false, value),
	};
	let end = digits
		.find(|c: char| !c.is_ascii_digit())
		.unwrap_or(digits.len());
	let number: i64 = digits[..end].parse().ok()?;
	Some(if negative { -number } else { number })
}

/// `successes`, `errors` and integers, comma-separated; other terms are
/// ignored.
pub fn parse_status_codes(value: &str) -> Vec<StatusFilter> {
	value
		.split(',')
		.filter_map(|term| match term {
			"successes" => Some(StatusFilter::Successes),
			"errors" => Some(StatusFilter::Errors),
			other => js_parse_int(other).map(StatusFilter::Exact),
		})
		.collect()
}

pub fn list_logs_query(params: ListLogsParams) -> Result<ListLogsQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	check_max_length(p, "/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	let level = check_one_of(p, "/level", params.level.as_deref(), &LOG_LEVELS).map(str::to_string);
	let actor_type = check_one_of(p, "/actor_type", params.actor_type.as_deref(), &ACTOR_TYPES)
		.map(str::to_string);
	let environment = check_one_of(
		p,
		"/environment",
		params.environment.as_deref(),
		&ENVIRONMENTS,
	)
	.map(str::to_string);
	check_text(p, "/event", params.event.as_deref(), SEARCH_MAX_LENGTH);
	check_text(
		p,
		"/search",
		params.search.as_deref(),
		LOG_SEARCH_MAX_LENGTH,
	);
	check_text(
		p,
		"/status_code",
		params.status_code.as_deref(),
		ID_MAX_LENGTH,
	);
	for (path, value) in [
		("/organization_id", &params.organization_id),
		("/service", &params.service),
		("/action", &params.action),
		("/resource_type", &params.resource_type),
		("/resource_id", &params.resource_id),
		("/actor_id", &params.actor_id),
	] {
		check_text(p, path, value.as_deref(), ID_MAX_LENGTH);
	}
	let start_date = date_time(p, "/start_date", params.start_date.as_deref());
	let end_date = date_time(p, "/end_date", params.end_date.as_deref());
	let limit = whole_number(p, "/limit", params.limit.as_deref(), 1, Some(100), 10);
	let page = whole_number(p, "/page", params.page.as_deref(), 1, None, 1);
	let status_codes = non_empty(params.status_code)
		.map(|value| parse_status_codes(&value))
		.unwrap_or_default();
	problems.into_result(
		"query",
		ListLogsQuery {
			cursor: non_empty(params.cursor),
			level,
			event: non_empty(params.event),
			status_codes,
			search: non_empty(params.search),
			start_date,
			end_date,
			limit,
			page,
			service: non_empty(params.service),
			action: non_empty(params.action),
			resource_type: non_empty(params.resource_type),
			resource_id: non_empty(params.resource_id),
			actor_type,
			actor_id: non_empty(params.actor_id),
			environment,
		},
	)
}

// ─── GET /v1/emails ────────────────────────────────────────────────────

/// `email_status` enum values.
pub const EMAIL_STATUSES: [&str; 7] = [
	"pending",
	"sent",
	"delivered",
	"failed",
	"bounced",
	"spam",
	"archived",
];

#[derive(Debug, Default, Deserialize)]
pub struct ListEmailLogsParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
	pub search: Option<String>,
	pub status: Option<String>,
	pub domain: Option<String>,
	pub api_key_id: Option<String>,
	pub start_date: Option<String>,
	pub end_date: Option<String>,
	pub recipient: Option<String>,
}

/// The `status` filter: a stored status, or an engagement event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmailStatusFilter {
	Status(String),
	HasEvent(&'static str),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListEmailLogsQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	pub search: Option<String>,
	pub status: Option<EmailStatusFilter>,
	pub domain: Option<String>,
	pub api_key_id: Option<String>,
	pub start_date: Option<DateTime<Utc>>,
	pub end_date: Option<DateTime<Utc>>,
	pub recipient: Option<String>,
}

pub const EMAIL_LIST_MAX_LIMIT: i64 = 100;

pub fn list_email_logs_query(params: ListEmailLogsParams) -> Result<ListEmailLogsQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	check_max_length(p, "/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	let page = whole_number(p, "/page", params.page.as_deref(), 1, None, 1);
	let limit = whole_number(
		p,
		"/limit",
		params.limit.as_deref(),
		1,
		Some(EMAIL_LIST_MAX_LIMIT),
		10,
	);
	check_text(p, "/search", params.search.as_deref(), SEARCH_MAX_LENGTH);
	check_text(p, "/domain", params.domain.as_deref(), ID_MAX_LENGTH);
	check_text(
		p,
		"/api_key_id",
		params.api_key_id.as_deref(),
		ID_MAX_LENGTH,
	);
	check_text(
		p,
		"/recipient",
		params.recipient.as_deref(),
		EMAIL_MAX_LENGTH,
	);
	let status = match params.status.as_deref() {
		None | Some("") => None,
		Some("opened") => Some(EmailStatusFilter::HasEvent("opened")),
		Some("clicked") => Some(EmailStatusFilter::HasEvent("clicked")),
		Some(status) if EMAIL_STATUSES.contains(&status) => {
			Some(EmailStatusFilter::Status(status.to_string()))
		}
		Some(_) => {
			p.add(
				"/status",
				format!(
					"must be one of: {}, opened, clicked",
					EMAIL_STATUSES.join(", ")
				),
			);
			None
		}
	};
	let start_date = date_time(p, "/start_date", params.start_date.as_deref());
	let end_date = date_time(p, "/end_date", params.end_date.as_deref());
	problems.into_result(
		"query",
		ListEmailLogsQuery {
			cursor: non_empty(params.cursor),
			page,
			limit,
			search: non_empty(params.search),
			status,
			domain: non_empty(params.domain),
			api_key_id: non_empty(params.api_key_id),
			start_date,
			end_date,
			recipient: non_empty(params.recipient),
		},
	)
}

// ─── GET /v1/emails/stats ──────────────────────────────────────────────

pub const STATS_INTERVALS: [&str; 2] = ["day", "hour"];

#[derive(Debug, Default, Deserialize)]
pub struct EmailStatsParams {
	/// Accepted and ignored: stats are always the caller's organization's.
	pub organization_id: Option<String>,
	pub domain_id: Option<String>,
	pub start_date: Option<String>,
	pub end_date: Option<String>,
	pub interval: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EmailStatsQuery {
	pub domain_id: Option<String>,
	pub start_date: Option<DateTime<Utc>>,
	pub end_date: Option<DateTime<Utc>>,
	/// `day` (default) or `hour`.
	pub hourly: bool,
}

pub fn email_stats_query(params: EmailStatsParams) -> Result<EmailStatsQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	check_text(
		p,
		"/organization_id",
		params.organization_id.as_deref(),
		ID_MAX_LENGTH,
	);
	check_text(p, "/domain_id", params.domain_id.as_deref(), ID_MAX_LENGTH);
	let start_date = date_time(p, "/start_date", params.start_date.as_deref());
	let end_date = date_time(p, "/end_date", params.end_date.as_deref());
	let interval = check_one_of(p, "/interval", params.interval.as_deref(), &STATS_INTERVALS);
	problems.into_result(
		"query",
		EmailStatsQuery {
			domain_id: non_empty(params.domain_id).filter(|domain| domain != "all"),
			start_date,
			end_date,
			hourly: interval == Some("hour"),
		},
	)
}

// ─── GET /v1/engagement ────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct EngagementParams {
	pub start_date: Option<String>,
	pub end_date: Option<String>,
	pub campaign_id: Option<String>,
	pub tz: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngagementQuery {
	pub start_date: Option<DateTime<Utc>>,
	pub end_date: Option<DateTime<Utc>>,
	pub campaign_id: Option<String>,
	pub tz: Option<String>,
}

pub fn engagement_query(params: EngagementParams) -> Result<EngagementQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	let start_date = date_time(p, "/start_date", params.start_date.as_deref());
	let end_date = date_time(p, "/end_date", params.end_date.as_deref());
	check_text(
		p,
		"/campaign_id",
		params.campaign_id.as_deref(),
		ID_MAX_LENGTH,
	);
	check_text(p, "/tz", params.tz.as_deref(), TIME_ZONE_MAX_LENGTH);
	problems.into_result(
		"query",
		EngagementQuery {
			start_date,
			end_date,
			campaign_id: non_empty(params.campaign_id),
			tz: params.tz,
		},
	)
}

// ─── GET /v1/emails/contact-activity ───────────────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct ContactActivityParams {
	pub cursor: Option<String>,
	pub email: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContactActivityQuery {
	pub cursor: Option<String>,
	pub email: String,
	pub page: i64,
	pub limit: i64,
}

pub fn contact_activity_query(
	params: ContactActivityParams,
) -> Result<ContactActivityQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	check_max_length(p, "/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	if params.email.is_none() {
		p.add("/email", "is required");
	}
	check_text(p, "/email", params.email.as_deref(), EMAIL_MAX_LENGTH);
	let page = whole_number(p, "/page", params.page.as_deref(), 1, None, 1);
	let limit = whole_number(p, "/limit", params.limit.as_deref(), 1, Some(50), 10);
	problems.into_result(
		"query",
		ContactActivityQuery {
			cursor: non_empty(params.cursor),
			email: params.email.unwrap_or_default(),
			page,
			limit,
		},
	)
}

// ─── GET /v1/contacts/{contact_id}/history ─────────────────────────────

#[derive(Debug, Default, Deserialize)]
pub struct ContactHistoryParams {
	pub cursor: Option<String>,
	pub page: Option<String>,
	pub limit: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContactHistoryQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
}

pub fn contact_history_query(
	params: ContactHistoryParams,
) -> Result<ContactHistoryQuery, ApiError> {
	let mut problems = Problems::default();
	let p = &mut problems;
	check_max_length(p, "/cursor", params.cursor.as_deref(), CURSOR_MAX_LENGTH);
	let page = whole_number(p, "/page", params.page.as_deref(), 1, None, 1);
	let limit = whole_number(p, "/limit", params.limit.as_deref(), 1, Some(50), 20);
	problems.into_result(
		"query",
		ContactHistoryQuery {
			cursor: non_empty(params.cursor),
			page,
			limit,
		},
	)
}

// ─── POST /v1/onboarding/dashboard ─────────────────────────────────────

/// The trimmed `apiKey` of `{ "apiKey": "rl_..." }`. `body` is `None` when
/// the request had no JSON body.
pub fn onboarding_body(body: Option<&Value>) -> Result<String, ApiError> {
	let mut problems = Problems::default();
	match body.and_then(Value::as_object) {
		None => problems.add("/", "expected a JSON object"),
		Some(object) => match object.get("apiKey") {
			None => problems.add("/apiKey", "missing field `apiKey`"),
			Some(Value::String(key)) => {
				if key.is_empty() {
					problems.add("/apiKey", "must be at least 1 character");
				}
				check_max_length(&mut problems, "/apiKey", Some(key), API_KEY_MAX_LENGTH);
				return problems.into_result("body", key.trim().to_string());
			}
			Some(_) => problems.add("/apiKey", "expected a string"),
		},
	}
	problems.into_result("body", String::new())
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	fn problems(error: ApiError) -> Vec<String> {
		assert_eq!(error.status.as_u16(), 422);
		error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, ms: u32) -> DateTime<Utc> {
		NaiveDate::from_ymd_opt(y, mo, d)
			.unwrap()
			.and_hms_milli_opt(h, mi, s, ms)
			.unwrap()
			.and_utc()
	}

	#[test]
	fn date_times_need_a_zone_and_convert_to_utc() {
		assert_eq!(
			parse_date_time("2026-03-04T05:06:07.123456Z"),
			Some(utc(2026, 3, 4, 5, 6, 7, 123))
		);
		assert_eq!(
			parse_date_time("2026-03-04 07:06:07+02:00"),
			Some(utc(2026, 3, 4, 5, 6, 7, 0))
		);
		assert_eq!(
			parse_date_time("2026-03-04t00:30:00-0130"),
			Some(utc(2026, 3, 4, 2, 0, 0, 0))
		);
		assert_eq!(
			parse_date_time("2026-03-04T05:06:07.5z"),
			Some(utc(2026, 3, 4, 5, 6, 7, 500))
		);
		for bad in [
			"2026-03-04T05:06:07",
			"2026-02-30T00:00:00Z",
			"2026-02-30",
			"2026-3-4",
			"20260304",
			"2026-03-04T24:00:00Z",
			"yesterday",
			"",
			"2026-3-4T05:06:07Z",
		] {
			assert_eq!(parse_date_time(bad), None, "{bad}");
		}
	}

	#[test]
	fn a_date_alone_is_utc_midnight_like_javascript() {
		assert_eq!(
			parse_date_time("2026-12-05"),
			Some(utc(2026, 12, 5, 0, 0, 0, 0))
		);
		// Every route that takes dates accepts it.
		let date = || Some("2026-12-05".to_string());
		let midnight = Some(utc(2026, 12, 5, 0, 0, 0, 0));
		let logs = list_logs_query(ListLogsParams {
			start_date: date(),
			end_date: date(),
			..Default::default()
		})
		.unwrap();
		assert_eq!((logs.start_date, logs.end_date), (midnight, midnight));
		let emails = list_email_logs_query(ListEmailLogsParams {
			start_date: date(),
			..Default::default()
		})
		.unwrap();
		assert_eq!(emails.start_date, midnight);
		let stats = email_stats_query(EmailStatsParams {
			end_date: date(),
			..Default::default()
		})
		.unwrap();
		assert_eq!(stats.end_date, midnight);
		let engagement = engagement_query(EngagementParams {
			start_date: date(),
			..Default::default()
		})
		.unwrap();
		assert_eq!(engagement.start_date, midnight);
	}

	#[test]
	fn log_search_is_bounded_because_it_scans_metadata() {
		let search = |length: usize| {
			list_logs_query(ListLogsParams {
				search: Some("a".repeat(length)),
				..Default::default()
			})
		};
		assert!(search(LOG_SEARCH_MAX_LENGTH).is_ok());
		assert_eq!(
			problems(search(LOG_SEARCH_MAX_LENGTH + 1).unwrap_err()),
			["/search"]
		);
	}

	#[test]
	fn parse_int_matches_javascript() {
		assert_eq!(js_parse_int("404"), Some(404));
		assert_eq!(js_parse_int(" 200abc"), Some(200));
		assert_eq!(js_parse_int("4.5"), Some(4));
		assert_eq!(js_parse_int("-1"), Some(-1));
		assert_eq!(js_parse_int("abc"), None);
		assert_eq!(js_parse_int(""), None);
		assert_eq!(
			parse_status_codes("successes,errors,404,nope"),
			[
				StatusFilter::Successes,
				StatusFilter::Errors,
				StatusFilter::Exact(404)
			]
		);
	}

	#[test]
	fn list_logs_defaults_and_problems() {
		let query = list_logs_query(ListLogsParams::default()).unwrap();
		assert_eq!((query.limit, query.page), (10, 1));

		let query = list_logs_query(ListLogsParams {
			event: Some(String::new()),
			status_code: Some("nope".into()),
			cursor: Some(String::new()),
			..Default::default()
		})
		.unwrap();
		assert_eq!(query.event, None);
		assert_eq!(query.cursor, None);
		assert!(query.status_codes.is_empty());

		let error = list_logs_query(ListLogsParams {
			level: Some("trace".into()),
			limit: Some("101".into()),
			page: Some("0".into()),
			actor_type: Some(String::new()),
			environment: Some("staging".into()),
			start_date: Some("2026-01-01T00:00:00".into()),
			resource_id: Some("r".repeat(256)),
			search: Some("a\u{0}b".into()),
			..Default::default()
		})
		.unwrap_err();
		assert_eq!(
			problems(error),
			[
				"/level",
				"/actor_type",
				"/environment",
				"/search",
				"/resource_id",
				"/start_date",
				"/limit",
				"/page"
			]
		);
	}

	#[test]
	fn email_list_status_and_limits() {
		let parse = |status: &str| {
			list_email_logs_query(ListEmailLogsParams {
				status: Some(status.into()),
				..Default::default()
			})
		};
		assert_eq!(parse("").unwrap().status, None);
		assert_eq!(
			parse("opened").unwrap().status,
			Some(EmailStatusFilter::HasEvent("opened"))
		);
		assert_eq!(
			parse("bounced").unwrap().status,
			Some(EmailStatusFilter::Status("bounced".into()))
		);
		assert_eq!(problems(parse("weird").unwrap_err()), ["/status"]);

		let query = list_email_logs_query(ListEmailLogsParams::default()).unwrap();
		assert_eq!((query.page, query.limit), (1, 10));
		let error = list_email_logs_query(ListEmailLogsParams {
			page: Some("0".into()),
			limit: Some("1000".into()),
			recipient: Some("x".repeat(321)),
			..Default::default()
		})
		.unwrap_err();
		assert_eq!(problems(error), ["/page", "/limit", "/recipient"]);
	}

	#[test]
	fn stats_interval_and_domain() {
		let query = email_stats_query(EmailStatsParams {
			domain_id: Some("all".into()),
			interval: Some("hour".into()),
			..Default::default()
		})
		.unwrap();
		assert_eq!(query.domain_id, None);
		assert!(query.hourly);
		assert!(
			!email_stats_query(EmailStatsParams::default())
				.unwrap()
				.hourly
		);
		let error = email_stats_query(EmailStatsParams {
			interval: Some("week".into()),
			..Default::default()
		})
		.unwrap_err();
		assert_eq!(problems(error), ["/interval"]);
	}

	#[test]
	fn contact_queries() {
		assert_eq!(
			problems(contact_activity_query(ContactActivityParams::default()).unwrap_err()),
			["/email"]
		);
		let query = contact_activity_query(ContactActivityParams {
			email: Some("a@b.c".into()),
			..Default::default()
		})
		.unwrap();
		assert_eq!((query.page, query.limit), (1, 10));
		assert_eq!(
			problems(
				contact_activity_query(ContactActivityParams {
					email: Some("a@b.c".into()),
					limit: Some("51".into()),
					..Default::default()
				})
				.unwrap_err()
			),
			["/limit"]
		);
		let history = contact_history_query(ContactHistoryParams::default()).unwrap();
		assert_eq!((history.page, history.limit), (1, 20));
	}

	#[test]
	fn path_ids_are_bounded_and_printable() {
		assert!(path_id("log_id", "req_abc").is_ok());
		assert_eq!(problems(path_id("log_id", "").unwrap_err()), ["/log_id"]);
		assert_eq!(
			problems(path_id("id", &"a".repeat(256)).unwrap_err()),
			["/id"]
		);
		assert_eq!(problems(path_id("id", "a\nb").unwrap_err()), ["/id"]);
	}

	#[test]
	fn onboarding_body_needs_an_api_key() {
		assert_eq!(
			onboarding_body(Some(&json!({"apiKey": "  rl_x  "}))).unwrap(),
			"rl_x"
		);
		assert_eq!(problems(onboarding_body(None).unwrap_err()), ["/"]);
		assert_eq!(
			problems(onboarding_body(Some(&json!({}))).unwrap_err()),
			["/apiKey"]
		);
		assert_eq!(
			problems(onboarding_body(Some(&json!({"apiKey": ""}))).unwrap_err()),
			["/apiKey"]
		);
		assert_eq!(
			problems(onboarding_body(Some(&json!({"apiKey": 1}))).unwrap_err()),
			["/apiKey"]
		);
	}
}
