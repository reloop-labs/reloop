//! The `since` / `until` time window of the emails routes: ISO 8601
//! instants (RFC 3339, as `Date.toISOString()` writes them) on
//! `email_log.created_at`, half-open `[since, until)`.
//!
//! Rules (422 at `/since` or `/until` otherwise):
//! - each must parse as an RFC 3339 instant;
//! - `since` is at most [`MAX_LOOKBACK_DAYS`] days before now (plus
//!   [`LOOKBACK_GRACE_SECONDS`] for request latency and clock skew);
//! - `until` is after `since`; with `until` open (now), `since` is at most
//!   [`LOOKBACK_GRACE_SECONDS`] in the future, so a client clock slightly
//!   ahead of the server's (asking from its local midnight) gets an empty
//!   window instead of a 422;
//! - `until - since` is at most the route's `max_days` (with the same
//!   grace when `until` is open and so means now).

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use reloop_service::{ApiError, error::ApiFieldError};

/// Oldest `since` accepted, in days before now.
pub const MAX_LOOKBACK_DAYS: i64 = 90;
/// Slack on the lookback so a client asking for exactly "90 days ago" is
/// not refused for the time its request took.
pub const LOOKBACK_GRACE_SECONDS: i64 = 60;

/// A validated window, in UTC (`email_log.created_at` is a UTC
/// `timestamp`). Either bound may be absent on the list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Window {
	pub since: Option<NaiveDateTime>,
	pub until: Option<NaiveDateTime>,
}

/// The lookback grace, also allowed on the span when `until` is open (it
/// ends at "now", which moved while the request travelled).
fn open_grace(open: bool) -> Duration {
	if open {
		Duration::seconds(LOOKBACK_GRACE_SECONDS)
	} else {
		Duration::zero()
	}
}

fn field(path: &str, message: impl Into<String>) -> ApiFieldError {
	ApiFieldError {
		path: path.into(),
		message: message.into(),
	}
}

/// An RFC 3339 instant as a naive UTC timestamp; an empty value is absent.
fn parse_instant(
	path: &str,
	value: Option<&str>,
	errors: &mut Vec<ApiFieldError>,
) -> Option<NaiveDateTime> {
	let value = value.map(str::trim).filter(|v| !v.is_empty())?;
	match DateTime::parse_from_rfc3339(value) {
		Ok(at) => Some(at.with_timezone(&Utc).naive_utc()),
		Err(_) => {
			errors.push(field(
				path,
				"must be an ISO 8601 date-time with a time zone, e.g. 2026-12-16T00:00:00.000Z",
			));
			None
		}
	}
}

/// Validates `since` / `until` against `now` (see the module docs).
/// `since_required` makes an absent `since` a 422.
pub fn parse_window(
	since: Option<&str>,
	until: Option<&str>,
	since_required: bool,
	max_days: i64,
	now: NaiveDateTime,
) -> Result<Window, ApiError> {
	let mut errors = Vec::new();
	let since_at = parse_instant("/since", since, &mut errors);
	let until_at = parse_instant("/until", until, &mut errors);
	if since_required && since_at.is_none() && errors.iter().all(|e| e.path != "/since") {
		errors.push(field("/since", "is required"));
	}
	if let Some(since) = since_at {
		let earliest =
			now - Duration::days(MAX_LOOKBACK_DAYS) - Duration::seconds(LOOKBACK_GRACE_SECONDS);
		if since < earliest {
			errors.push(field(
				"/since",
				format!("must be within the last {MAX_LOOKBACK_DAYS} days"),
			));
		}
		// An open `until` ends the window now for these checks.
		let end = until_at.unwrap_or(now);
		let misordered = match until_at {
			Some(until) if until <= since => Some(("/until", "must be after since")),
			None if since > now + open_grace(true) => Some(("/since", "must be in the past")),
			_ => None,
		};
		if let Some((path, message)) = misordered {
			errors.push(field(path, message));
		} else if end - since > Duration::days(max_days) + open_grace(until_at.is_none()) {
			errors.push(field(
				"/until",
				format!("the window may span at most {max_days} days"),
			));
		}
	}
	if errors.is_empty() {
		Ok(Window {
			since: since_at,
			until: until_at,
		})
	} else {
		Err(ApiError::validation("query string", errors))
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;

	fn now() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 12, 16)
			.unwrap()
			.and_hms_opt(12, 0, 0)
			.unwrap()
	}

	fn paths(error: ApiError) -> Vec<String> {
		assert_eq!(error.status, 422);
		error
			.body
			.errors
			.unwrap_or_default()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn parses_iso_instants_in_any_offset() {
		let w = parse_window(
			Some("2026-12-16T00:00:00.000Z"),
			Some("2026-12-16T06:00:00+05:30"),
			true,
			31,
			now(),
		)
		.unwrap();
		assert_eq!(w.since.unwrap().to_string(), "2026-12-16 00:00:00");
		assert_eq!(w.until.unwrap().to_string(), "2026-12-16 00:30:00");
		let open = parse_window(None, Some(""), false, 90, now()).unwrap();
		assert_eq!(open, Window::default());
	}

	#[test]
	fn rejects_bad_windows() {
		let w = |s: Option<&str>, u: Option<&str>, max| parse_window(s, u, true, max, now());
		assert_eq!(paths(w(None, None, 31).unwrap_err()), ["/since"]);
		assert_eq!(paths(w(Some("today"), None, 31).unwrap_err()), ["/since"]);
		assert_eq!(
			paths(w(Some("2026-12-16"), Some("x"), 31).unwrap_err()),
			["/since", "/until"]
		);
		// More than 90 days back.
		assert_eq!(
			paths(w(Some("2026-09-01T00:00:00Z"), None, 200).unwrap_err()),
			["/since"]
		);
		// Exactly 90 days back is fine, as is the grace minute.
		assert!(w(Some("2026-09-17T11:59:30Z"), None, 90).is_ok());
		// until not after since.
		assert_eq!(
			paths(
				w(
					Some("2026-12-10T00:00:00Z"),
					Some("2026-12-10T00:00:00Z"),
					31
				)
				.unwrap_err()
			),
			["/until"]
		);
		// since in the future with an open until.
		assert_eq!(
			paths(w(Some("2026-12-17T00:00:00Z"), None, 31).unwrap_err()),
			["/since"]
		);
		assert_eq!(
			paths(w(Some("2026-12-16T12:01:01Z"), None, 31).unwrap_err()),
			["/since"]
		);
		// A client clock up to a minute ahead: an empty window, not a 422.
		assert!(w(Some("2026-12-16T12:00:30Z"), None, 31).is_ok());
		assert!(w(Some("2026-12-16T12:00:00Z"), None, 31).is_ok());
		// A window longer than the route allows.
		assert_eq!(
			paths(
				w(
					Some("2026-11-01T00:00:00Z"),
					Some("2026-12-02T00:00:01Z"),
					31
				)
				.unwrap_err()
			),
			["/until"]
		);
		assert!(
			w(
				Some("2026-11-01T00:00:00Z"),
				Some("2026-12-02T00:00:00Z"),
				31
			)
			.is_ok()
		);
		// Open until: the window ends now.
		assert_eq!(
			paths(w(Some("2026-11-01T00:00:00Z"), None, 31).unwrap_err()),
			["/until"]
		);
		assert!(w(Some("2026-11-01T00:00:00Z"), None, 90).is_ok());
	}

	#[test]
	fn list_window_is_optional() {
		let w = parse_window(None, Some("2026-12-01T00:00:00Z"), false, 90, now()).unwrap();
		assert_eq!(w.since, None);
		assert!(w.until.is_some());
	}
}
