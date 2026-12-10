//! JavaScript semantics the API contract and the stored rows depend on:
//! timestamps like `Date#toISOString`, numbers like `JSON.stringify` and
//! `Number#toFixed`, truthiness, and how node-postgres sent JSON scalars.
//! Shared by the HTTP side and `ingest/`, so both write and print values the
//! way the TypeScript service did.

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde::Serializer;
use serde_json::{Map, Value};

// ─── Time ──────────────────────────────────────────────────────────────

/// `2025-12-10T12:34:56.789Z` for a `timestamp` column (UTC wall time).
pub fn iso(at: NaiveDateTime) -> String {
	iso_utc(at.and_utc())
}

/// `2025-12-10T12:34:56.789Z` for a `timestamptz` column or a clock reading.
pub fn iso_utc(at: DateTime<Utc>) -> String {
	at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Now, at the millisecond precision of a JS `Date`, so stored timestamps
/// compare equal to the ones the TypeScript services write.
pub fn now_ms() -> DateTime<Utc> {
	truncate_ms(Utc::now())
}

pub fn truncate_ms(at: DateTime<Utc>) -> DateTime<Utc> {
	DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or(at)
}

// ─── Truthiness and JSON fields ────────────────────────────────────────

/// JavaScript truthiness of a JSON value (`if (value)`).
pub fn truthy(value: Option<&Value>) -> bool {
	match value {
		None | Some(Value::Null) => false,
		Some(Value::Bool(b)) => *b,
		Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
		Some(Value::String(s)) => !s.is_empty(),
		Some(Value::Array(_) | Value::Object(_)) => true,
	}
}

/// `value` as a string when it is a non-empty JSON string, i.e. what a TS
/// `a || b` chain would pick. Other JSON types count as absent.
pub fn truthy_str(value: Option<&Value>) -> Option<&str> {
	value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// `value` as a string when it is a JSON string (even empty), i.e. what a TS
/// `a ?? b` chain would pick for a string-typed field.
pub fn present_str(value: Option<&Value>) -> Option<&str> {
	value.and_then(Value::as_str)
}

/// A JSON value as Postgres received it from node-postgres for a text
/// column: strings as-is, other scalars in their text form, objects and
/// arrays as JSON text, null as absent.
pub fn pg_text(value: Option<&Value>) -> Option<String> {
	match value? {
		Value::Null => None,
		Value::String(s) => Some(s.clone()),
		other => Some(other.to_string()),
	}
}

/// `value ?? null`.
pub fn or_null(value: Option<&Value>) -> Value {
	value.cloned().unwrap_or(Value::Null)
}

/// `value ?? {}`.
pub fn or_empty_object(value: Value) -> Value {
	if value.is_null() {
		Value::Object(Map::new())
	} else {
		value
	}
}

/// `value ?? []`.
pub fn or_empty_array(value: Value) -> Value {
	if value.is_null() {
		Value::Array(Vec::new())
	} else {
		value
	}
}

/// A scalar interpolated into a template string (`${value}`).
pub fn template(value: &Value) -> String {
	match value {
		Value::String(s) => s.clone(),
		other => other.to_string(),
	}
}

// ─── Numbers ───────────────────────────────────────────────────────────

/// Serializes a float the way JavaScript prints numbers: `100`, not `100.0`.
pub fn js_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
	if value.fract() == 0.0 && value.is_finite() && value.abs() < 9_007_199_254_740_992.0 {
		serializer.serialize_i64(*value as i64)
	} else {
		serializer.serialize_f64(*value)
	}
}

/// [`js_number`] for every element of a list.
pub fn js_numbers<S: Serializer>(values: &[f64], serializer: S) -> Result<S::Ok, S::Error> {
	use serde::ser::SerializeSeq;

	struct JsNumber(f64);
	impl serde::Serialize for JsNumber {
		fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
			js_number(&self.0, serializer)
		}
	}

	let mut seq = serializer.serialize_seq(Some(values.len()))?;
	for value in values {
		seq.serialize_element(&JsNumber(*value))?;
	}
	seq.end()
}

/// `Number#toFixed(digits)`. Rust's `{:.N}` rounds exact ties to even; JS
/// rounds them away from zero for the non-negative values used here.
pub fn to_fixed(x: f64, digits: usize) -> String {
	if !x.is_finite() {
		return if x.is_nan() {
			"NaN".to_string()
		} else if x > 0.0 {
			"Infinity".to_string()
		} else {
			"-Infinity".to_string()
		};
	}
	let rounded = format!("{x:.digits$}");
	// An exact tie prints as "5" then only zeros after the kept digits (an
	// f64 with a terminating expansion this short prints exactly).
	let wide = format!("{:.40}", x.abs());
	let Some(dot) = wide.find('.') else {
		return rounded;
	};
	let rest = &wide[dot + 1 + digits..];
	let is_tie = rest.starts_with('5') && rest[1..].bytes().all(|b| b == b'0');
	if !is_tie || x < 0.0 {
		return rounded;
	}
	let step = 10f64.powi(-(digits as i32));
	let up = format!("{:.digits$}", x + step / 2.0);
	if up.parse::<f64>().unwrap_or(0.0) > rounded.parse::<f64>().unwrap_or(0.0) {
		up
	} else {
		rounded
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	#[test]
	fn iso_has_millisecond_precision_and_z() {
		let at = NaiveDate::from_ymd_opt(2026, 3, 4)
			.unwrap()
			.and_hms_micro_opt(5, 6, 7, 123_456)
			.unwrap();
		assert_eq!(iso(at), "2026-03-04T05:06:07.123Z");
		assert_eq!(iso_utc(at.and_utc()), "2026-03-04T05:06:07.123Z");
		let whole = DateTime::from_timestamp(1_765_400_000, 0).unwrap();
		assert_eq!(iso_utc(whole), "2025-12-10T20:53:20.000Z");
		assert_eq!(now_ms().timestamp_subsec_micros() % 1000, 0);
	}

	#[test]
	fn truthiness() {
		assert!(!truthy(None));
		assert!(!truthy(Some(&json!(null))));
		assert!(!truthy(Some(&json!(""))));
		assert!(!truthy(Some(&json!(0))));
		assert!(!truthy(Some(&json!(false))));
		assert!(truthy(Some(&json!(550))));
		assert!(truthy(Some(&json!("x"))));
		assert!(truthy(Some(&json!({}))));
		assert_eq!(truthy_str(Some(&json!(""))), None);
		assert_eq!(present_str(Some(&json!(""))), Some(""));
		assert_eq!(pg_text(Some(&json!(12))), Some("12".to_string()));
		assert_eq!(pg_text(Some(&json!(null))), None);
		assert_eq!(template(&json!(null)), "null");
	}

	#[test]
	fn null_defaults() {
		assert_eq!(or_empty_object(json!(null)), json!({}));
		assert_eq!(or_empty_object(json!({"a": 1})), json!({"a": 1}));
		assert_eq!(or_empty_array(json!(null)), json!([]));
	}

	#[test]
	fn numbers_print_like_javascript() {
		#[derive(serde::Serialize)]
		struct Rates {
			#[serde(serialize_with = "js_numbers")]
			rate: Vec<f64>,
		}
		let json = serde_json::to_string(&Rates {
			rate: vec![100.0, 0.0, 66.67, 33.33],
		})
		.unwrap();
		assert_eq!(json, r#"{"rate":[100,0,66.67,33.33]}"#);
	}

	#[test]
	fn to_fixed_rounds_ties_up_like_js() {
		assert_eq!(to_fixed(0.125, 2), "0.13");
		assert_eq!(to_fixed(0.375, 2), "0.38");
		assert_eq!(to_fixed(2.5, 0), "3");
		assert_eq!(to_fixed(4.5, 0), "5");
		// Not exact ties in binary: same as JS.
		assert_eq!(to_fixed(1.005, 2), "1.00");
		assert_eq!(to_fixed(12.345, 2), "12.35");
		assert_eq!(to_fixed(0.0, 2), "0.00");
		assert_eq!(to_fixed(5.0, 2), "5.00");
		assert_eq!(to_fixed(0.3, 2), "0.30");
	}
}
