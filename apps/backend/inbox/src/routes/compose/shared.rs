//! Small pieces the reply, reply-all and forward controllers share: request
//! headers, JS truthiness and `Array.prototype.join` over stored JSON.

use axum::http::HeaderMap;
use serde_json::Value;

use crate::mail_send::address_key;

/// `request.headers.get(name)`.
pub fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
	headers.get(name).and_then(|v| v.to_str().ok())
}

/// `value || undefined` for strings.
pub fn non_empty(value: Option<String>) -> Option<String> {
	value.filter(|v| !v.is_empty())
}

/// A stored `string[]` JSON column (`Array.isArray(x) ? x : []`), keeping
/// only its strings.
pub fn string_array(value: Option<&Value>) -> Vec<String> {
	match value {
		Some(Value::Array(items)) => items
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_string)
			.collect(),
		_ => Vec::new(),
	}
}

/// `Array.prototype.join(", ")` over a stored JSON array: `null` is empty,
/// other non-strings are stringified.
pub fn js_join(items: &[Value]) -> String {
	items
		.iter()
		.map(|v| match v {
			Value::String(s) => s.clone(),
			Value::Null => String::new(),
			Value::Array(inner) => {
				// Nested arrays join with ","; objects are "[object Object]".
				inner
					.iter()
					.map(|v| js_join(std::slice::from_ref(v)))
					.collect::<Vec<_>>()
					.join(",")
			}
			Value::Object(_) => "[object Object]".to_string(),
			other => other.to_string(),
		})
		.collect::<Vec<_>>()
		.join(", ")
}

/// The reply's `To` as a list (`Array.isArray(replyTo) ? replyTo : [replyTo]`).
pub fn recipients_list(value: &Value) -> Vec<String> {
	match value {
		Value::Array(items) => items
			.iter()
			.filter_map(Value::as_str)
			.map(str::to_string)
			.collect(),
		Value::String(s) => vec![s.clone()],
		_ => Vec::new(),
	}
}

/// Reply-all's default CC: the original's To and CC minus ourselves (any
/// case / `+tag`), the reply's own recipients and duplicates.
pub fn default_reply_all_cc(
	our_email: &str,
	reply_to: &[String],
	original_to: &[String],
	original_cc: &[String],
) -> Vec<String> {
	let mut excluded: Vec<String> = std::iter::once(our_email)
		.chain(reply_to.iter().map(String::as_str))
		.filter(|e| !e.is_empty())
		.map(address_key)
		.collect();
	let mut cc = Vec::new();
	for email in original_to.iter().chain(original_cc) {
		let key = if email.is_empty() {
			String::new()
		} else {
			address_key(email)
		};
		if key.is_empty() || excluded.contains(&key) {
			continue;
		}
		excluded.push(key);
		cc.push(email.clone());
	}
	cc
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn reply_all_cc_drops_us_the_recipients_and_dupes() {
		let cc = default_reply_all_cc(
			"Support@Acme.com",
			&["alice@x.com".into()],
			&[
				"support+tag@acme.com".into(),
				"Bob <bob@x.com>".into(),
				"".into(),
			],
			&[
				"ALICE@x.com".into(),
				"bob@X.com".into(),
				"carol@x.com".into(),
			],
		);
		assert_eq!(cc, ["Bob <bob@x.com>", "carol@x.com"]);
	}

	#[test]
	fn join_and_lists_follow_js() {
		assert_eq!(js_join(&[json!("a"), json!(null), json!(1)]), "a, , 1");
		assert_eq!(string_array(Some(&json!(["a", 2, "b"]))), ["a", "b"]);
		assert!(string_array(Some(&json!("a"))).is_empty());
		assert_eq!(recipients_list(&json!("a")), ["a"]);
		assert_eq!(recipients_list(&json!(["a", "b"])), ["a", "b"]);
	}
}
