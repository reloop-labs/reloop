//! JavaScript-compatible helpers shared by the address and lookalike tools
//! (`temp_email_checker`, `email_health_check`, `lookalike_watch`), so their
//! output matches the TS service byte for byte: `String.prototype.trim`,
//! UTF-16 lengths, number formatting, `localeCompare` order, and the TypeBox
//! request checks (422).

use std::{cmp::Ordering, collections::HashMap, future::Future};

use axum::{body::Bytes, extract::Query, extract::rejection::BytesRejection, http::Uri};
use reloop_service::{ApiError, ApiResult, error::ApiFieldError};
use serde::Serializer;
use serde_json::{Map, Value};

/// `String.prototype.trim`'s whitespace: ECMAScript WhiteSpace and
/// LineTerminator. Unlike `char::is_whitespace` it includes U+FEFF and
/// excludes U+0085.
pub fn is_js_whitespace(c: char) -> bool {
	match c {
		'\u{FEFF}' => true,
		'\u{0085}' => false,
		c => c.is_whitespace(),
	}
}

/// `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
	text.trim_matches(is_js_whitespace)
}

/// `string.length` (UTF-16 code units), which TypeBox `maxLength` and the TS
/// controllers count.
pub fn js_len(text: &str) -> usize {
	text.encode_utf16().count()
}

/// Serializes a score the way `JSON.stringify` does: integral values without
/// a fraction (`1`, not `1.0`), others in shortest round-trip form.
pub fn js_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
	if value.is_finite() && value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		serializer.serialize_i64(*value as i64)
	} else {
		serializer.serialize_f64(*value)
	}
}

/// Primary collation weight of an ASCII character in ICU's root order
/// (alternate = non-ignorable), which Bun's `localeCompare` uses: punctuation
/// first in CLDR order, then digits, then letters case-insensitively.
fn primary(c: char) -> u32 {
	const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
	if let Some(index) = PUNCTUATION.find(c) {
		return 1 + index as u32;
	}
	match c {
		' ' => 0,
		'0'..='9' => 100 + (c as u32 - '0' as u32),
		'a'..='z' => 200 + (c as u32 - 'a' as u32),
		'A'..='Z' => 200 + (c as u32 - 'A' as u32),
		other => 1_000 + other as u32,
	}
}

/// `a.localeCompare(b)` for host names (ASCII letters, digits, `-`, `.`,
/// `_`): primary weights first, then lowercase before uppercase.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
	a.chars()
		.map(primary)
		.cmp(b.chars().map(primary))
		.then_with(|| {
			a.chars()
				.map(|c| c.is_ascii_uppercase())
				.cmp(b.chars().map(|c| c.is_ascii_uppercase()))
		})
}

/// The current time as `Date.prototype.toISOString` prints it.
pub fn iso_now() -> String {
	chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A 422 listing one problem, shaped like the TS `apiErrorsPlugin` output
/// for a TypeBox failure (`on` is `"body"`, `"query"` or `"params"`).
pub fn invalid(on: &str, path: &str, message: &str) -> ApiError {
	ApiError::validation(
		on,
		vec![ApiFieldError {
			path: path.to_string(),
			message: message.to_string(),
		}],
	)
}

/// 413 for a body over the route's cap.
pub fn body_too_large() -> ApiError {
	ApiError::new(413, "Request body too large")
		.why("The request body is larger than this endpoint accepts.")
		.fix("Send a smaller request.")
}

/// The JSON object body of a POST (`t.Object` in TS). Malformed JSON is the
/// shared 400; anything that is not an object is a 422.
pub fn json_object(body: Result<Bytes, BytesRejection>) -> ApiResult<Map<String, Value>> {
	let bytes = body.map_err(|rejection| {
		if rejection.status().as_u16() == 413 {
			body_too_large()
		} else {
			ApiError::malformed_body()
		}
	})?;
	if bytes.iter().all(u8::is_ascii_whitespace) {
		return Err(invalid("body", "/", "Expected object"));
	}
	match serde_json::from_slice::<Value>(&bytes) {
		Ok(Value::Object(map)) => Ok(map),
		Ok(_) => Err(invalid("body", "/", "Expected object")),
		Err(_) => Err(ApiError::malformed_body()),
	}
}

/// The query string as a map (`?email=...`). The first value of a repeated
/// key wins.
pub fn query_map(uri: &Uri) -> ApiResult<HashMap<String, String>> {
	let pairs = Query::<Vec<(String, String)>>::try_from_uri(uri)
		.map_err(|_| invalid("query", "/", "Expected a valid query string"))?;
	let mut map = HashMap::new();
	for (key, value) in pairs.0 {
		map.entry(key).or_insert(value);
	}
	Ok(map)
}

/// A string field with TypeBox `minLength` / `maxLength` (UTF-16 units).
/// `None` when absent; a 422 when present with the wrong type or length.
pub fn optional_string(
	value: Option<&Value>,
	on: &str,
	field: &str,
	min: usize,
	max: usize,
) -> ApiResult<Option<String>> {
	let path = format!("/{field}");
	match value {
		None => Ok(None),
		Some(Value::String(text)) => {
			let length = js_len(text);
			if length < min {
				return Err(invalid(
					on,
					&path,
					&format!("Expected string length greater or equal to {min}"),
				));
			}
			if length > max {
				return Err(invalid(
					on,
					&path,
					&format!("Expected string length less or equal to {max}"),
				));
			}
			Ok(Some(text.clone()))
		}
		Some(_) => Err(invalid(on, &path, "Expected string")),
	}
}

/// [`optional_string`] for a required field.
pub fn required_string(
	value: Option<&Value>,
	on: &str,
	field: &str,
	min: usize,
	max: usize,
) -> ApiResult<String> {
	optional_string(value, on, field, min, max)?
		.ok_or_else(|| invalid(on, &format!("/{field}"), "Expected required property"))
}

/// `Promise.all`: awaits futures concurrently on the current task, keeping
/// their order.
pub async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
	let mut futures: Vec<_> = futures.into_iter().map(Box::pin).collect();
	let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
	std::future::poll_fn(|cx| {
		let mut pending = false;
		for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
			if output.is_none() {
				match future.as_mut().poll(cx) {
					std::task::Poll::Ready(value) => *output = Some(value),
					std::task::Poll::Pending => pending = true,
				}
			}
		}
		if pending {
			std::task::Poll::Pending
		} else {
			std::task::Poll::Ready(())
		}
	})
	.await;
	outputs.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trim_matches_javascript() {
		assert_eq!(js_trim("\u{FEFF} a@b.com \n"), "a@b.com");
		assert_eq!(js_trim("\u{0085}x"), "\u{0085}x");
		assert_eq!(js_len("a😀"), 3);
	}

	#[test]
	fn numbers_print_like_json_stringify() {
		#[derive(serde::Serialize)]
		struct N(#[serde(serialize_with = "js_number")] f64);
		let text = |v: f64| serde_json::to_string(&N(v)).unwrap();
		assert_eq!(text(1.0), "1");
		assert_eq!(text(0.0), "0");
		assert_eq!(text(0.94), "0.94");
		assert_eq!(text(0.999), "0.999");
		assert_eq!(text(0.31), "0.31");
	}

	/// Vectors recorded from Bun 1.3 `Array.prototype.sort` with
	/// `localeCompare`.
	#[test]
	fn locale_compare_matches_bun() {
		let mut names = vec![
			"mx-1.a", "mx.a", "mx1.a", "MX.a", "mx_a", "mxa", "mx.b", "mx-b", "mx0.a", "a.b",
			"A.b", "mx9", "mx10",
		];
		names.sort_by(|a, b| locale_compare(a, b));
		assert_eq!(
			names,
			[
				"a.b", "A.b", "mx_a", "mx-1.a", "mx-b", "mx.a", "MX.a", "mx.b", "mx0.a", "mx1.a",
				"mx10", "mx9", "mxa"
			]
		);
		assert_eq!(locale_compare("ab", "Aa"), Ordering::Greater);
		assert_eq!(locale_compare("a-b", "ab"), Ordering::Less);
	}
}
