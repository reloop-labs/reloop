//! Request parsing for the domain tools (auth-checker, spoof-checker,
//! who-sends, dns-lookup): the TypeBox schemas of `model/tools.model.ts`.
//!
//! - a JSON body that is not an object, a missing required field, a
//!   non-string or a length outside the schema is a 422 (`Invalid request`,
//!   with a JSON-pointer path), as Elysia's validator answered;
//! - unparsable JSON is a 400 (`Malformed request body`);
//! - a body over the route cap is a 413.
//!
//! Lengths are counted in UTF-16 units, like TypeBox.

use std::collections::HashMap;

use axum::{
	body::Bytes,
	extract::{
		Query,
		rejection::{BytesRejection, QueryRejection},
	},
	http::StatusCode,
};
use reloop_service::{ApiError, error::ApiFieldError};
use serde_json::{Map, Value};

use super::js::utf16_len;
use crate::config::limits::SMALL_BODY_BYTES;

/// One string field of a schema.
#[derive(Debug, Clone, Copy)]
pub struct StringRule {
	pub name: &'static str,
	pub required: bool,
	pub min: usize,
	pub max: usize,
	/// `t.Union([t.Literal(..)])`: the only accepted values.
	pub one_of: Option<&'static [&'static str]>,
}

impl StringRule {
	pub const fn required(name: &'static str, min: usize, max: usize) -> Self {
		Self {
			name,
			required: true,
			min,
			max,
			one_of: None,
		}
	}

	pub const fn optional(name: &'static str, min: usize, max: usize) -> Self {
		Self {
			name,
			required: false,
			min,
			max,
			one_of: None,
		}
	}

	pub const fn literal(name: &'static str, values: &'static [&'static str]) -> Self {
		Self {
			name,
			required: false,
			min: 0,
			max: usize::MAX,
			one_of: Some(values),
		}
	}
}

fn problem(path: String, message: impl Into<String>) -> ApiFieldError {
	ApiFieldError {
		path,
		message: message.into(),
	}
}

fn check(
	rule: &StringRule,
	value: Option<&Value>,
	problems: &mut Vec<ApiFieldError>,
) -> Option<String> {
	let path = format!("/{}", rule.name);
	let value = match value {
		None => {
			if rule.required {
				problems.push(problem(path, "Expected required property"));
			}
			return None;
		}
		Some(Value::String(value)) => value,
		Some(_) => {
			problems.push(problem(
				path,
				if rule.one_of.is_some() {
					"Expected union value"
				} else {
					"Expected string"
				},
			));
			return None;
		}
	};
	if let Some(allowed) = rule.one_of {
		if !allowed.contains(&value.as_str()) {
			problems.push(problem(path, "Expected union value"));
			return None;
		}
		return Some(value.clone());
	}
	let length = utf16_len(value);
	if length < rule.min {
		problems.push(problem(
			path,
			format!("Expected string length greater or equal to {}", rule.min),
		));
		return None;
	}
	if length > rule.max {
		problems.push(problem(
			path,
			format!("Expected string length less or equal to {}", rule.max),
		));
		return None;
	}
	Some(value.clone())
}

fn validate(
	on: &str,
	get: impl Fn(&str) -> Option<Value>,
	rules: &[StringRule],
) -> Result<Vec<Option<String>>, ApiError> {
	let mut problems = Vec::new();
	let values = rules
		.iter()
		.map(|rule| check(rule, get(rule.name).as_ref(), &mut problems))
		.collect();
	if problems.is_empty() {
		Ok(values)
	} else {
		Err(ApiError::validation(on, problems))
	}
}

/// 413 for a body over the route's cap (the platform maps it the same way
/// for every tool).
fn too_large() -> ApiError {
	ApiError::new(413, "Request body too large")
		.why(format!(
			"This endpoint accepts up to {} KB.",
			SMALL_BODY_BYTES / 1024
		))
		.fix("Send a single domain in the request body.")
}

/// The JSON body's string fields per `rules`, in order.
pub fn body_strings(
	body: Result<Bytes, BytesRejection>,
	rules: &[StringRule],
) -> Result<Vec<Option<String>>, ApiError> {
	let bytes = body.map_err(|rejection| {
		if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
			too_large()
		} else {
			ApiError::malformed_body()
		}
	})?;
	if bytes.iter().all(u8::is_ascii_whitespace) {
		return Err(ApiError::validation(
			"body",
			vec![problem("/".into(), "Expected object")],
		));
	}
	let value: Value = serde_json::from_slice(&bytes).map_err(|_| ApiError::malformed_body())?;
	let Value::Object(object) = value else {
		return Err(ApiError::validation(
			"body",
			vec![problem("/".into(), "Expected object")],
		));
	};
	let object: Map<String, Value> = object;
	validate("body", |name| object.get(name).cloned(), rules)
}

/// The query string's fields per `rules`, in order.
pub fn query_strings(
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
	rules: &[StringRule],
) -> Result<Vec<Option<String>>, ApiError> {
	let Ok(Query(query)) = query else {
		return Err(ApiError::validation("query", Vec::new()));
	};
	validate(
		"query",
		|name| query.get(name).map(|v| Value::String(v.clone())),
		rules,
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	const RULES: [StringRule; 2] = [
		StringRule::required("domain", 1, 255),
		StringRule::optional("selector", 0, 100),
	];

	fn body(raw: &str) -> Result<Vec<Option<String>>, ApiError> {
		body_strings(Ok(Bytes::from(raw.to_string())), &RULES)
	}

	#[test]
	fn body_validation_matches_typebox() {
		assert_eq!(
			body(r#"{"domain":"x.com","extra":1}"#).unwrap(),
			[Some("x.com".to_string()), None]
		);
		assert_eq!(
			body(r#"{"domain":" ","selector":""}"#).unwrap(),
			[Some(" ".to_string()), Some(String::new())]
		);
		for bad in [
			"{}",
			r#"{"domain":""}"#,
			r#"{"domain":1}"#,
			r#"{"domain":null}"#,
			r#"{"domain":"x.com","selector":null}"#,
			"[]",
			"",
		] {
			let error = body(bad).unwrap_err();
			assert_eq!(error.status.as_u16(), 422, "{bad}");
		}
		let long = format!(r#"{{"domain":"{}"}}"#, "é".repeat(256));
		assert_eq!(body(&long).unwrap_err().status.as_u16(), 422);
		assert_eq!(body("{nope").unwrap_err().status.as_u16(), 400);
	}

	#[test]
	fn literals_are_checked() {
		let rules = [StringRule::literal("recordType", &["A", "MX"])];
		let ok = body_strings(Ok(Bytes::from_static(br#"{"recordType":"MX"}"#)), &rules);
		assert_eq!(ok.unwrap(), [Some("MX".to_string())]);
		let bad = body_strings(Ok(Bytes::from_static(br#"{"recordType":"mx"}"#)), &rules);
		assert_eq!(bad.unwrap_err().status.as_u16(), 422);
	}
}
