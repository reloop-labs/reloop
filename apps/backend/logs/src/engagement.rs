//! Pure parts of `GET /v1/engagement`: the viewer's time zone and the
//! best-time heatmap.

use std::{str::FromStr, sync::LazyLock};

use chrono_tz::Tz;
use regex::Regex;

/// Below this many first opens a "best time" would be noise.
pub const MIN_BEST_TIME_SAMPLE: i64 = 30;
/// Clients, devices and countries returned.
pub const TOP_N: i64 = 8;

/// The heatmap's time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeZone {
	/// An IANA name (or `UTC`), passed to Postgres' `AT TIME ZONE` as is.
	Named(String),
	/// A fixed offset such as `+05:30`, in minutes east of UTC. Not passed
	/// to Postgres as text: it reads `'+05:30'` as a POSIX zone, where the
	/// sign is inverted (5:30 *west*). It is applied as an interval instead.
	Offset { minutes: i32, label: String },
}

impl TimeZone {
	/// The zone as the caller wrote it, for the response's `timeZone`.
	pub fn label(&self) -> &str {
		match self {
			Self::Named(name) => name,
			Self::Offset { label, .. } => label,
		}
	}
}

/// `tz` when it names a time zone (case-insensitively, like
/// `Intl.DateTimeFormat`) or is a fixed `±HH:MM` offset, else UTC.
pub fn resolve_time_zone(tz: Option<&str>) -> TimeZone {
	match tz {
		Some(tz) if !tz.is_empty() && is_time_zone(tz) => TimeZone::Named(tz.to_string()),
		Some(tz) => match fixed_offset_minutes(tz) {
			Some(minutes) => TimeZone::Offset {
				minutes,
				label: tz.to_string(),
			},
			None => TimeZone::Named("UTC".to_string()),
		},
		None => TimeZone::Named("UTC".to_string()),
	}
}

/// `+05:30` → 330, `-08:00` → -480 (ISO 8601: positive is east of UTC).
fn fixed_offset_minutes(tz: &str) -> Option<i32> {
	static OFFSET: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"^([+-])(\d{2}):?(\d{2})$").unwrap());
	let captures = OFFSET.captures(tz)?;
	let hours: i32 = captures[2].parse().ok()?;
	let minutes: i32 = captures[3].parse().ok()?;
	if hours > 14 || minutes > 59 {
		return None;
	}
	let total = hours * 60 + minutes;
	Some(if &captures[1] == "-" { -total } else { total })
}

fn is_time_zone(name: &str) -> bool {
	Tz::from_str(name).is_ok() || Tz::from_str_insensitive(name).is_ok()
}

/// 7 rows (Monday first) by 24 hours of zeros.
pub fn empty_heatmap() -> Vec<Vec<i64>> {
	vec![vec![0; 24]; 7]
}

/// The busiest day/hour cell (first one on ties), or `None` when the sample
/// is too small to trust or every cell is zero.
pub fn pick_best_time(heatmap: &[Vec<i64>], sample_size: i64) -> Option<(usize, usize)> {
	if sample_size < MIN_BEST_TIME_SAMPLE {
		return None;
	}
	let mut best = None;
	let mut max = 0;
	for (day, hours) in heatmap.iter().enumerate() {
		for (hour, &count) in hours.iter().enumerate() {
			if count > max {
				max = count;
				best = Some((day, hour));
			}
		}
	}
	best
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn returns_the_busiest_day_and_hour() {
		let mut heatmap = empty_heatmap();
		heatmap[6][9] = 40;
		heatmap[1][14] = 12;
		assert_eq!(pick_best_time(&heatmap, 52), Some((6, 9)));
	}

	#[test]
	fn stays_quiet_until_there_is_enough_data() {
		let mut heatmap = empty_heatmap();
		heatmap[0][8] = 5;
		assert_eq!(pick_best_time(&heatmap, 5), None);
		assert_eq!(pick_best_time(&empty_heatmap(), 100), None);
	}

	fn named(name: &str) -> TimeZone {
		TimeZone::Named(name.to_string())
	}

	#[test]
	fn keeps_valid_iana_zones_and_falls_back_to_utc() {
		assert_eq!(
			resolve_time_zone(Some("Asia/Kolkata")),
			named("Asia/Kolkata")
		);
		assert_eq!(
			resolve_time_zone(Some("asia/kolkata")),
			named("asia/kolkata")
		);
		assert_eq!(resolve_time_zone(Some("Not/AZone")), named("UTC"));
		assert_eq!(resolve_time_zone(Some("")), named("UTC"));
		assert_eq!(resolve_time_zone(None), named("UTC"));
	}

	#[test]
	fn fixed_offsets_keep_their_sign() {
		let offset = |tz: &str| match resolve_time_zone(Some(tz)) {
			TimeZone::Offset { minutes, label } => {
				assert_eq!(label, tz);
				Some(minutes)
			}
			TimeZone::Named(_) => None,
		};
		assert_eq!(offset("+05:30"), Some(330));
		assert_eq!(offset("-08:00"), Some(-480));
		assert_eq!(offset("+0545"), Some(345));
		assert_eq!(offset("+00:00"), Some(0));
		assert_eq!(offset("+15:00"), None);
		assert_eq!(offset("+05:60"), None);
		assert_eq!(offset("05:30"), None);
		assert_eq!(resolve_time_zone(Some("+05:30")).label(), "+05:30");
	}

	#[test]
	fn heatmap_is_seven_by_twenty_four() {
		let heatmap = empty_heatmap();
		assert_eq!(heatmap.len(), 7);
		assert!(heatmap.iter().all(|hours| hours.len() == 24));
	}
}
