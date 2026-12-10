//! `/v1/*` handlers, and the pagination they share.

pub mod contact_activity;
pub mod contact_history;
pub mod email_stats;
pub mod engagement;
pub mod get_email_log;
pub mod get_log;
pub mod list_email_logs;
pub mod list_logs;
pub mod onboarding_dashboard;

use chrono::NaiveDateTime;
use reloop_service::{
	ApiResult,
	pagination::{CursorPosition, decode_cursor, encode_cursor},
};

use crate::errors;

/// The decoded `cursor`, if any (400 "Invalid cursor" when malformed).
pub fn cursor_position(cursor: Option<&str>) -> ApiResult<Option<CursorPosition>> {
	cursor.map(decode_cursor).transpose()
}

/// Deepest offset page: `page × limit` may not pass this. A deep OFFSET
/// makes Postgres read and discard every row before it; `cursor` pages cost
/// the same at any depth.
pub const MAX_OFFSET_ROWS: i64 = 10_000;

/// The OFFSET for `page`. With a cursor, pagination is keyset-based and
/// `page` is ignored; without one, a page past [`MAX_OFFSET_ROWS`] is a 422
/// pointing at `cursor`.
pub fn offset(after: Option<&CursorPosition>, page: i64, limit: i64) -> ApiResult<i64> {
	if after.is_some() {
		return Ok(0);
	}
	if page.saturating_mul(limit) > MAX_OFFSET_ROWS {
		return Err(errors::page_too_deep(MAX_OFFSET_ROWS));
	}
	Ok((page - 1) * limit)
}

/// A page from `limit + 1` fetched rows (`toCursorPage`): drops the probe
/// row and points `nextCursor` at the last row returned.
pub struct Page<T> {
	pub items: Vec<T>,
	pub has_more: bool,
	pub next_cursor: Option<String>,
}

pub fn to_page<T>(
	mut rows: Vec<T>,
	limit: i64,
	key: impl Fn(&T) -> (NaiveDateTime, &str),
) -> Page<T> {
	let limit = usize::try_from(limit).unwrap_or(0);
	let has_more = rows.len() > limit;
	rows.truncate(limit);
	let next_cursor = match rows.last() {
		Some(last) if has_more => {
			let (created_at, id) = key(last);
			Some(encode_cursor(created_at, id))
		}
		_ => None,
	};
	Page {
		items: rows,
		has_more,
		next_cursor,
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;

	#[test]
	fn pages_drop_the_probe_row() {
		let at = NaiveDate::from_ymd_opt(2026, 3, 4)
			.unwrap()
			.and_hms_milli_opt(5, 6, 7, 123)
			.unwrap();
		let rows = vec![(at, "a"), (at, "b"), (at, "c")];
		let page = to_page(rows.clone(), 2, |row| (row.0, row.1));
		assert_eq!(page.items.len(), 2);
		assert!(page.has_more);
		let next = decode_cursor(page.next_cursor.as_deref().unwrap()).unwrap();
		assert_eq!(next.id, "b");
		let last = to_page(rows, 3, |row| (row.0, row.1));
		assert!(!last.has_more);
		assert_eq!(last.next_cursor, None);
	}

	#[test]
	fn cursors_override_the_page() {
		assert_eq!(offset(None, 3, 10).unwrap(), 20);
		let position = CursorPosition {
			created_at: NaiveDate::from_ymd_opt(2026, 1, 1)
				.unwrap()
				.and_hms_opt(0, 0, 0)
				.unwrap(),
			id: "x".into(),
		};
		assert_eq!(offset(Some(&position), 3, 10).unwrap(), 0);
		// Any depth is fine with a cursor.
		assert_eq!(offset(Some(&position), 1_000_000, 100).unwrap(), 0);
		assert_eq!(cursor_position(Some("garbage!")).unwrap_err().status, 400);
	}

	#[test]
	fn offset_pages_stop_at_ten_thousand_rows() {
		assert_eq!(offset(None, 100, 100).unwrap(), 9_900);
		assert_eq!(offset(None, 1_000, 10).unwrap(), 9_990);
		let error = offset(None, 101, 100).unwrap_err();
		assert_eq!(error.status, 422);
		assert!(error.body.fix.unwrap().contains("cursor"));
		assert_eq!(offset(None, i64::MAX, 100).unwrap_err().status, 422);
	}
}
