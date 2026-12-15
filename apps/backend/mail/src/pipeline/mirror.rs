//! Elysia's body normalization (`normalize: true`, exact-mirror 0.2.2) for
//! `sendEmailBody` and `sendBatchBody`. Elysia ran the generated mirror
//! function on the parsed body, then validated and handed on what it
//! returned, and used the raw body when the mirror threw. The audit entry's
//! `requestBody` is that value too, also when validation failed.
//!
//! The mirror copies the schema's properties in schema order and drops the
//! rest, with JavaScript's semantics for odd shapes, which decide whether a
//! body validates (recorded in Bun):
//! - a non-object body becomes `{}` (`null` throws: the raw `null`);
//! - `headers` and `template.variables` are copied with `Object.keys`, so a
//!   string becomes `{"0": "a", ...}` and a number or boolean `{}`;
//! - `template` that is not an object becomes `{}`;
//! - `attachments` and `tags` are copied with `new Array(v.length)`, so a
//!   string becomes one entry per character and an object `[undefined]`;
//!   `null` entries become `{}`;
//! - in a batch, a `null` email throws (the raw body is validated).
//!
//! The generated code, for reference (`createMirror(MailModel.sendEmailBody,
//! { TypeCompiler })`): `{from:v.from, to:v.to===undefined?undefined:v.to,
//! ..., headers:...(()=>{const ar0s=Object.keys(v.headers),ar0v={};...})(),
//! attachments:...((ar0s)=>{const ar0v=new Array(ar0s.length);for(let
//! i=0;i<ar0s.length;i++){const ar0p=ar0s[i];ar0v[i]={content:ar0p?.content,
//! ...}}})(v.attachments), ..., template:{id:v.template?.id, ...}}`, then the
//! optional keys that came out `undefined` are deleted.

use serde_json::{Map, Value};

/// The mirror threw (a TypeError or RangeError in JS).
struct Throw;

/// `undefined` is `None`.
type Js = Option<Value>;

/// Loops longer than this would hang the JS mirror (`new Array(2 ** 32 - 1)`
/// is valid there); treat them as a throw, so the raw body is validated.
const MAX_LOOP: f64 = 10_000.0;

/// `sendEmailBody`'s mirror applied to a parsed body, or the body itself
/// when the mirror throws.
pub fn send_body(body: Value) -> Value {
	match email(Some(&body)) {
		Ok(Some(cleaned)) => cleaned,
		Ok(None) | Err(Throw) => body,
	}
}

/// `sendBatchBody`'s mirror applied to a parsed body, or the body itself
/// when the mirror throws.
pub fn batch_body(body: Value) -> Value {
	match array(&body, |item| email(item.as_ref())) {
		Ok(cleaned) => cleaned,
		Err(Throw) => body,
	}
}

/// `v.<key>` (`optional`: `v?.<key>`) on a JSON value.
fn get(value: Option<&Value>, key: &str, optional: bool) -> Result<Js, Throw> {
	let Some(value) = value else {
		return if optional { Ok(None) } else { Err(Throw) };
	};
	Ok(match value {
		Value::Null if optional => None,
		Value::Null => return Err(Throw),
		Value::Object(map) => map.get(key).cloned(),
		Value::Array(items) if key == "length" => Some(Value::from(items.len())),
		Value::Array(items) => index(key).and_then(|i| items.get(i)).cloned(),
		Value::String(text) if key == "length" => Some(Value::from(text.encode_utf16().count())),
		Value::String(text) => index(key).and_then(|i| utf16_unit(text, i)),
		Value::Bool(_) | Value::Number(_) => None,
	})
}

/// A canonical array index (`"0"`, `"12"`, not `"01"`).
fn index(key: &str) -> Option<usize> {
	let i: usize = key.parse().ok()?;
	(i.to_string() == key).then_some(i)
}

/// `"text"[i]`: one UTF-16 code unit (a lone surrogate becomes U+FFFD).
fn utf16_unit(text: &str, i: usize) -> Option<Value> {
	let unit = text.encode_utf16().nth(i)?;
	Some(Value::String(String::from_utf16_lossy(&[unit])))
}

/// `Object.keys(v)` with the values: integer-like keys ascending first, then
/// the others in insertion order. `null` throws.
fn object_entries(value: &Value) -> Result<Vec<(String, Value)>, Throw> {
	Ok(match value {
		Value::Null => return Err(Throw),
		Value::Object(map) => {
			let mut integers: Vec<(u32, &String, &Value)> = Vec::new();
			let mut others = Vec::new();
			for (key, value) in map {
				match key.parse::<u32>() {
					Ok(i) if i < u32::MAX && i.to_string() == *key => {
						integers.push((i, key, value))
					}
					_ => others.push((key.clone(), value.clone())),
				}
			}
			integers.sort_by_key(|(i, _, _)| *i);
			integers
				.into_iter()
				.map(|(_, key, value)| (key.clone(), value.clone()))
				.chain(others)
				.collect()
		}
		Value::Array(items) => items
			.iter()
			.enumerate()
			.map(|(i, v)| (i.to_string(), v.clone()))
			.collect(),
		Value::String(text) => text
			.encode_utf16()
			.enumerate()
			.map(|(i, unit)| {
				(
					i.to_string(),
					Value::String(String::from_utf16_lossy(&[unit])),
				)
			})
			.collect(),
		Value::Bool(_) | Value::Number(_) => Vec::new(),
	})
}

/// JS `ToNumber` for the values a `length` can be.
fn to_number(value: &Js) -> f64 {
	match value {
		None => f64::NAN,
		Some(Value::Null) => 0.0,
		Some(Value::Bool(b)) => f64::from(u8::from(*b)),
		Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
		Some(Value::String(text)) => string_to_number(text),
		Some(Value::Array(items)) => string_to_number(&array_to_string(items)),
		Some(Value::Object(_)) => f64::NAN,
	}
}

/// `Array.prototype.join(",")` as `String(array)`.
fn array_to_string(items: &[Value]) -> String {
	items
		.iter()
		.map(|item| match item {
			Value::Null => String::new(),
			Value::String(text) => text.clone(),
			Value::Array(inner) => array_to_string(inner),
			Value::Object(_) => "[object Object]".into(),
			other => other.to_string(),
		})
		.collect::<Vec<_>>()
		.join(",")
}

/// `Number(text)` for decimal, hex/octal/binary and `Infinity` literals.
fn string_to_number(text: &str) -> f64 {
	let trimmed = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
	if trimmed.is_empty() {
		return 0.0;
	}
	let (sign, digits) = match trimmed.as_bytes()[0] {
		b'-' => (-1.0, &trimmed[1..]),
		b'+' => (1.0, &trimmed[1..]),
		_ => (1.0, trimmed),
	};
	if digits == "Infinity" {
		return sign * f64::INFINITY;
	}
	for (prefix, radix) in [
		("0x", 16),
		("0X", 16),
		("0o", 8),
		("0O", 8),
		("0b", 2),
		("0B", 2),
	] {
		if let Some(rest) = trimmed.strip_prefix(prefix) {
			return u64::from_str_radix(rest, radix).map_or(f64::NAN, |n| n as f64);
		}
	}
	let decimal = digits
		.bytes()
		.all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
	if !decimal || digits.starts_with(['e', 'E']) {
		return f64::NAN;
	}
	digits.parse::<f64>().map_or(f64::NAN, |n| sign * n)
}

/// `((ar0s)=>{const ar0v=new Array(ar0s.length);for(let i=0;i<ar0s.length;
/// i++){const ar0p=ar0s[i];ar0v[i]=item(ar0p)}return ar0v})(value)`.
/// Unassigned slots are holes (`undefined`), JSON `null`.
fn array(value: &Value, item: impl Fn(Js) -> Result<Js, Throw>) -> Result<Value, Throw> {
	let length = get(Some(value), "length", false)?;
	// `new Array(length)`.
	let mut out: Vec<Js> = match &length {
		Some(Value::Number(n)) => {
			let n = n.as_f64().unwrap_or(f64::NAN);
			if n.fract() != 0.0 || !(0.0..4_294_967_296.0).contains(&n) {
				return Err(Throw);
			}
			if n > MAX_LOOP {
				return Err(Throw);
			}
			vec![None; n as usize]
		}
		other => vec![other.clone()],
	};
	let count = to_number(&length);
	if count > MAX_LOOP {
		return Err(Throw);
	}
	let mut i = 0usize;
	while (i as f64) < count {
		let element = get(Some(value), &i.to_string(), false)?;
		let mirrored = item(element)?;
		if i < out.len() {
			out[i] = mirrored;
		} else {
			out.resize(i, None);
			out.push(mirrored);
		}
		i += 1;
	}
	Ok(Value::Array(
		out.into_iter().map(|v| v.unwrap_or(Value::Null)).collect(),
	))
}

/// `Object.keys(value)` copied into a new object (`headers`, and
/// `template.variables`, whose loop then reads `.content` (etc.) on each
/// value: a `null` value throws).
fn record(value: &Value, read_values: bool) -> Result<Value, Throw> {
	let mut out = Map::new();
	for (key, value) in object_entries(value)? {
		if read_values && value.is_null() {
			return Err(Throw);
		}
		out.insert(key, value);
	}
	Ok(Value::Object(out))
}

/// One email (`v`, or `ar0p` in a batch: no optional chaining on the email
/// itself, so `null`/`undefined` throws).
fn email(v: Option<&Value>) -> Result<Js, Throw> {
	let field = |key: &str| get(v, key, false);
	let mut out = Map::new();
	let mut put = |key: &str, value: Js| {
		if let Some(value) = value {
			out.insert(key.to_string(), value);
		}
	};
	for key in [
		"from",
		"to",
		"subject",
		"cc",
		"bcc",
		"text",
		"html",
		"reply_to",
		"scheduled_at",
	] {
		put(key, field(key)?);
	}
	let headers = match field("headers")? {
		Some(headers) => Some(record(&headers, false)?),
		None => None,
	};
	put("headers", headers);
	put("channel_id", field("channel_id")?);
	let attachments = match field("attachments")? {
		Some(list) => Some(array(&list, |item| {
			let item = item.as_ref();
			let mut entry = Map::new();
			for key in ["content", "filename", "path", "content_type", "content_id"] {
				if let Some(value) = get(item, key, true)? {
					entry.insert(key.to_string(), value);
				}
			}
			Ok(Some(Value::Object(entry)))
		})?),
		None => None,
	};
	put("attachments", attachments);
	let tags = match field("tags")? {
		Some(list) => Some(array(&list, |item| {
			let item = item.as_ref();
			let mut entry = Map::new();
			for key in ["name", "value"] {
				if let Some(value) = get(item, key, true)? {
					entry.insert(key.to_string(), value);
				}
			}
			Ok(Some(Value::Object(entry)))
		})?),
		None => None,
	};
	put("tags", tags);
	let template = match field("template")? {
		Some(template) => {
			let template = Some(&template);
			let mut entry = Map::new();
			for key in ["id", "slug"] {
				if let Some(value) = get(template, key, true)? {
					entry.insert(key.to_string(), value);
				}
			}
			if let Some(variables) = get(template, "variables", true)? {
				entry.insert("variables".into(), record(&variables, true)?);
			}
			Some(Value::Object(entry))
		}
		None => None,
	};
	put("template", template);
	put("thread_id", field("thread_id")?);
	put("idempotency_key", field("idempotency_key")?);
	Ok(Some(Value::Object(out)))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	/// Expected values recorded from Bun (`createMirror` with the TS schemas).
	#[test]
	fn send_bodies_mirror_like_elysia() {
		assert_eq!(send_body(json!([])), json!({}));
		assert_eq!(send_body(json!([1, {"a": 1}])), json!({}));
		assert_eq!(send_body(json!(null)), json!(null));
		assert_eq!(send_body(json!(5)), json!({}));
		assert_eq!(send_body(json!("str")), json!({}));
		assert_eq!(send_body(json!({"a": 1})), json!({}));
		assert_eq!(
			send_body(json!({"x": 1, "to": [1], "from": 5})),
			json!({"from": 5, "to": [1]})
		);
		assert_eq!(
			send_body(
				json!({"headers": "ab", "template": "t", "attachments": "xy", "tags": [null]})
			),
			json!({
				"headers": {"0": "a", "1": "b"},
				"attachments": [{}, {}],
				"tags": [{}],
				"template": {}
			})
		);
		assert_eq!(
			send_body(json!({"headers": 5, "template": null, "attachments": {}})),
			json!({"headers": {}, "attachments": [null], "template": {}})
		);
		assert_eq!(
			send_body(json!({"headers": {"b": "1", "2": "x", "1": "y"}})),
			json!({"headers": {"1": "y", "2": "x", "b": "1"}})
		);
		// `Object.keys(null)` and a `null` variable value throw: raw body.
		let raw = json!({"headers": null, "x": 1});
		assert_eq!(send_body(raw.clone()), raw);
		let raw = json!({"template": {"variables": {"a": null}}, "x": 1});
		assert_eq!(send_body(raw.clone()), raw);
		let raw = json!({"attachments": null});
		assert_eq!(send_body(raw.clone()), raw);
		assert_eq!(
			send_body(
				json!({"attachments": [null, {"content": null, "x": 1}], "template": {"id": "t", "slug": null, "z": 1}})
			),
			json!({"attachments": [{}, {"content": null}], "template": {"id": "t", "slug": null}})
		);
	}

	#[test]
	fn batch_bodies_mirror_like_elysia() {
		assert_eq!(batch_body(json!([])), json!([]));
		assert_eq!(batch_body(json!([1, {"a": 1}])), json!([{}, {}]));
		assert_eq!(batch_body(json!(null)), json!(null));
		assert_eq!(batch_body(json!(5)), json!([null]));
		assert_eq!(batch_body(json!(true)), json!([null]));
		assert_eq!(batch_body(json!("str")), json!([{}, {}, {}]));
		assert_eq!(batch_body(json!({"a": 1})), json!([null]));
		// A `null` email throws (`ar0p.from`): the raw body.
		let raw = json!([{"from": "a", "x": 2}, 5, null, "s", [1]]);
		assert_eq!(batch_body(raw.clone()), raw);
		assert_eq!(
			batch_body(json!([{"from": "a", "x": 2}, 5])),
			json!([{"from": "a"}, {}])
		);
		// `new Array(-1)` is a RangeError.
		let raw = json!({"length": -1});
		assert_eq!(batch_body(raw.clone()), raw);
		// `ar0p.from` on the `undefined` entries throws.
		let raw = json!({"length": 2});
		assert_eq!(batch_body(raw.clone()), raw);
		assert_eq!(batch_body(json!({"length": "x"})), json!(["x"]));
	}

	#[test]
	fn js_numbers() {
		assert_eq!(string_to_number(" 12 "), 12.0);
		assert_eq!(string_to_number(""), 0.0);
		assert_eq!(string_to_number("0x10"), 16.0);
		assert_eq!(string_to_number("1e3"), 1000.0);
		assert!(string_to_number("abc").is_nan());
		assert!(string_to_number("inf").is_nan());
		assert_eq!(to_number(&Some(json!([2]))), 2.0);
		assert_eq!(to_number(&Some(json!(true))), 1.0);
	}
}
