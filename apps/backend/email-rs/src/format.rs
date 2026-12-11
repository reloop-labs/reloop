//! Text formatting for mail. The TypeScript service used `toLocaleString()`,
//! whose output depended on the server's locale and time zone; everything
//! here is fixed: English month names, UTC, comma thousands separators.

use chrono::{DateTime, NaiveDateTime, Utc};

/// `Dec 11, 2026, 14:05 UTC`: the format the reputation notice already used
/// (`en-US`, 24-hour, UTC), now used for every timestamp in mail.
pub fn utc_datetime(at: DateTime<Utc>) -> String {
	at.format("%b %-d, %Y, %H:%M UTC").to_string()
}

/// [`utc_datetime`] of a `timestamp` column (UTC without a zone).
pub fn utc_naive(at: NaiveDateTime) -> String {
	utc_datetime(at.and_utc())
}

/// `Jan 1, 2027`.
pub fn utc_date(at: DateTime<Utc>) -> String {
	at.format("%b %-d, %Y").to_string()
}

/// Parses an ISO 8601 timestamp as JavaScript's `new Date(iso)` accepts the
/// ones our services publish (`toISOString()`).
pub fn parse_iso(value: &str) -> Option<DateTime<Utc>> {
	DateTime::parse_from_rfc3339(value.trim())
		.ok()
		.map(|at| at.with_timezone(&Utc))
}

/// `1234567` → `1,234,567` (`n.toLocaleString("en-US")` for integers).
pub fn thousands(n: i64) -> String {
	let digits = n.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
	if n < 0 {
		out.push('-');
	}
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// A count from a payload: rounded, never negative.
pub fn count(n: f64) -> i64 {
	if n.is_finite() {
		n.round().max(0.0) as i64
	} else {
		0
	}
}

/// `Number.prototype.toFixed`: rounds half away from zero on the exact
/// binary value, as JavaScript does (Rust's formatter rounds half to even).
pub fn to_fixed(value: f64, digits: usize) -> String {
	if !value.is_finite() {
		return value.to_string();
	}
	// The exact decimal expansion has at most ~1100 digits; 40 past the point
	// is enough to see whether we are below, at or above a tie.
	let exact = format!("{:.*}", digits + 40, value.abs());
	let (int_part, frac) = exact.split_once('.').unwrap_or((&exact, ""));
	let (kept, rest) = frac.split_at(digits);
	let round_up = rest.as_bytes().first().is_some_and(|&d| d >= b'5');
	let mut number: Vec<u8> = format!("{int_part}{kept}").into_bytes();
	if round_up {
		let mut i = number.len();
		loop {
			if i == 0 {
				number.insert(0, b'1');
				break;
			}
			i -= 1;
			if number[i] == b'9' {
				number[i] = b'0';
			} else {
				number[i] += 1;
				break;
			}
		}
	}
	let number = String::from_utf8(number).expect("ascii digits");
	let split = number.len() - digits;
	let sign = if value < 0.0 { "-" } else { "" };
	if digits == 0 {
		format!("{sign}{number}")
	} else {
		format!("{sign}{}.{}", &number[..split], &number[split..])
	}
}

/// A number as JavaScript prints it in a template string, for the values
/// our payloads carry: integers without `.0`, others in shortest form.
pub fn js_number(n: f64) -> String {
	if n.fract() == 0.0 && n.abs() < 1e15 {
		format!("{}", n as i64)
	} else {
		format!("{n}")
	}
}

/// `formatRate` of the reputation notice: `0.0123` → `1.2%`, `0.004` → `0.40%`.
pub fn rate(rate: f64) -> String {
	format!(
		"{}%",
		to_fixed(rate * 100.0, if rate < 0.01 { 2 } else { 1 })
	)
}

#[cfg(test)]
mod tests {
	use chrono::TimeZone;

	use super::*;

	#[test]
	fn timestamps_are_utc_and_locale_independent() {
		let at = Utc.with_ymd_and_hms(2026, 12, 1, 4, 5, 0).unwrap();
		assert_eq!(utc_datetime(at), "Dec 1, 2026, 04:05 UTC");
		assert_eq!(utc_date(at), "Dec 1, 2026");
		assert_eq!(utc_naive(at.naive_utc()), "Dec 1, 2026, 04:05 UTC");
		assert_eq!(
			parse_iso("2026-03-04T23:59:00.000Z")
				.map(utc_datetime)
				.as_deref(),
			Some("Mar 4, 2026, 23:59 UTC")
		);
		assert_eq!(
			parse_iso("2026-03-04T23:59:00+02:00")
				.map(utc_datetime)
				.as_deref(),
			Some("Mar 4, 2026, 21:59 UTC")
		);
		assert_eq!(parse_iso("next month"), None);
	}

	#[test]
	fn thousands_separators() {
		for (n, s) in [
			(0, "0"),
			(999, "999"),
			(1000, "1,000"),
			(12345, "12,345"),
			(1234567, "1,234,567"),
			(-1234, "-1,234"),
		] {
			assert_eq!(thousands(n), s);
		}
		assert_eq!(count(1199.6), 1200);
		assert_eq!(count(-3.0), 0);
		assert_eq!(count(f64::NAN), 0);
	}

	#[test]
	fn to_fixed_matches_javascript() {
		// Values checked against node: (x).toFixed(d).
		assert_eq!(to_fixed(1.005, 2), "1.00"); // 1.00499999…
		assert_eq!(to_fixed(0.125, 2), "0.13"); // exact tie rounds up
		assert_eq!(to_fixed(2.5, 0), "3");
		assert_eq!(to_fixed(9.96, 1), "10.0");
		assert_eq!(to_fixed(99.95, 1), "100.0"); // 99.9500000000000028…
		assert_eq!(to_fixed(0.0, 2), "0.00");
		assert_eq!(to_fixed(-1.25, 1), "-1.3");
	}

	#[test]
	fn rates_like_the_reputation_notice() {
		assert_eq!(rate(0.0123), "1.2%");
		assert_eq!(rate(0.004), "0.40%");
		assert_eq!(rate(0.05), "5.0%");
		assert_eq!(rate(0.0), "0.00%");
		assert_eq!(js_number(80.0), "80");
		assert_eq!(js_number(82.5), "82.5");
	}
}
