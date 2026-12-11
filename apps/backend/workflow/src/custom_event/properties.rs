//! Track payload properties (`lib/custom-event/validate-properties.ts`):
//! size caps, defaults and type coercion against the event's declared
//! properties. Undeclared keys are kept.

use serde_json::{Map, Value};

use crate::js;

/// Track properties are copied into the context of every enrollment the
/// event starts, so their size is capped.
pub const MAX_TRACK_PROPERTY_KEYS: usize = 100;
pub const MAX_TRACK_PROPERTY_KEY_LENGTH: usize = 128;
pub const MAX_TRACK_PROPERTIES_BYTES: usize = 16 * 1024;
/// Nesting levels below the top-level object (`{a: {b: 1}}` is depth 1).
pub const MAX_TRACK_PROPERTY_DEPTH: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyType {
	String,
	Number,
	Boolean,
}

impl PropertyType {
	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"string" => Some(Self::String),
			"number" => Some(Self::Number),
			"boolean" => Some(Self::Boolean),
			_ => None,
		}
	}
}

/// What validation needs of a `custom_event_property` row.
#[derive(Debug, Clone)]
pub struct PropertyDef {
	pub name: String,
	pub property_type: PropertyType,
	pub required: bool,
	pub default_value: Option<String>,
}

/// First size problem with `properties`, or `None` when it fits the caps.
pub fn track_properties_size_problem(properties: &Map<String, Value>) -> Option<String> {
	if properties.len() > MAX_TRACK_PROPERTY_KEYS {
		return Some(format!(
			"Send at most {MAX_TRACK_PROPERTY_KEYS} properties."
		));
	}
	if properties
		.keys()
		.any(|k| js::length(k) > MAX_TRACK_PROPERTY_KEY_LENGTH)
	{
		return Some(format!(
			"Property names can be at most {MAX_TRACK_PROPERTY_KEY_LENGTH} characters."
		));
	}
	// Iterative so a deeply nested body can't overflow the stack.
	let mut stack: Vec<(&Value, usize)> = properties.values().map(|v| (v, 0)).collect();
	while let Some((value, depth)) = stack.pop() {
		let children: Box<dyn Iterator<Item = &Value>> = match value {
			Value::Object(map) => Box::new(map.values()),
			Value::Array(items) => Box::new(items.iter()),
			_ => continue,
		};
		if depth >= MAX_TRACK_PROPERTY_DEPTH {
			return Some(format!(
				"Properties can be nested at most {MAX_TRACK_PROPERTY_DEPTH} levels deep."
			));
		}
		stack.extend(children.map(|child| (child, depth + 1)));
	}
	let bytes = serde_json::to_vec(properties).map_or(usize::MAX, |b| b.len());
	if bytes > MAX_TRACK_PROPERTIES_BYTES {
		return Some(format!(
			"Properties can be at most {} KB in total.",
			MAX_TRACK_PROPERTIES_BYTES / 1024
		));
	}
	None
}

/// The properties with defaults filled in and declared types coerced, or
/// the first problem.
pub fn validate_track_properties(
	defs: &[PropertyDef],
	properties: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, String> {
	let empty = Map::new();
	let input = properties.unwrap_or(&empty);
	if let Some(problem) = track_properties_size_problem(input) {
		return Err(problem);
	}
	let mut normalized = input.clone();

	for def in defs {
		let mut value = normalized.get(&def.name).cloned();
		let blank = match &value {
			None | Some(Value::Null) => true,
			Some(Value::String(s)) => s.is_empty(),
			_ => false,
		};
		if blank {
			match def.default_value.as_deref().filter(|d| !d.is_empty()) {
				Some(default) => {
					let coerced = coerce_default(def.property_type, default);
					normalized.insert(def.name.clone(), coerced.clone());
					value = Some(coerced);
				}
				None if def.required => {
					return Err(format!("Missing required property \"{}\".", def.name));
				}
				None => continue,
			}
		}
		let value = value.unwrap_or(Value::Null);
		match check_type(def.property_type, &value) {
			Ok(checked) => {
				normalized.insert(def.name.clone(), checked);
			}
			Err(error) => return Err(format!("Property \"{}\" {error}", def.name)),
		}
	}
	Ok(normalized)
}

fn coerce_default(property_type: PropertyType, raw: &str) -> Value {
	match property_type {
		PropertyType::Number => {
			let n = js::string_to_number(raw);
			if n.is_finite() {
				js::number_value(n)
			} else {
				Value::from(raw)
			}
		}
		PropertyType::Boolean => match raw {
			"true" | "1" => Value::Bool(true),
			"false" | "0" => Value::Bool(false),
			_ => Value::from(raw),
		},
		PropertyType::String => Value::from(raw),
	}
}

fn check_type(property_type: PropertyType, value: &Value) -> Result<Value, &'static str> {
	match property_type {
		PropertyType::String => match value {
			Value::String(_) => Ok(value.clone()),
			_ => Err("must be a string."),
		},
		PropertyType::Number => match value {
			Value::Number(_) => Ok(value.clone()),
			Value::String(s) if !js::js_trim(s).is_empty() => {
				let n = js::string_to_number(s);
				if n.is_finite() {
					Ok(js::number_value(n))
				} else {
					Err("must be a number.")
				}
			}
			_ => Err("must be a number."),
		},
		PropertyType::Boolean => match value {
			Value::Bool(_) => Ok(value.clone()),
			Value::String(s) if s == "true" || s == "1" => Ok(Value::Bool(true)),
			Value::String(s) if s == "false" || s == "0" => Ok(Value::Bool(false)),
			Value::Number(n) if n.as_f64() == Some(1.0) => Ok(Value::Bool(true)),
			Value::Number(n) if n.as_f64() == Some(0.0) => Ok(Value::Bool(false)),
			_ => Err("must be a boolean."),
		},
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn def(
		name: &str,
		property_type: PropertyType,
		required: bool,
		default: Option<&str>,
	) -> PropertyDef {
		PropertyDef {
			name: name.into(),
			property_type,
			required,
			default_value: default.map(Into::into),
		}
	}

	fn props(value: Value) -> Map<String, Value> {
		value.as_object().unwrap().clone()
	}

	#[test]
	fn fills_required_defaults_and_coerces_numbers() {
		let result = validate_track_properties(
			&[
				def("plan", PropertyType::String, true, Some("free")),
				def("seats", PropertyType::Number, false, None),
			],
			Some(&props(json!({"seats": "3"}))),
		)
		.unwrap();
		assert_eq!(Value::Object(result), json!({"seats": 3, "plan": "free"}));
	}

	#[test]
	fn rejects_a_missing_required_property() {
		let error = validate_track_properties(
			&[def("plan", PropertyType::String, true, None)],
			Some(&Map::new()),
		)
		.unwrap_err();
		assert_eq!(error, "Missing required property \"plan\".");
	}

	#[test]
	fn coerces_booleans_and_rejects_wrong_types() {
		let result = validate_track_properties(
			&[
				def("a", PropertyType::Boolean, false, None),
				def("b", PropertyType::Boolean, false, Some("0")),
			],
			Some(&props(json!({"a": 1}))),
		)
		.unwrap();
		assert_eq!(Value::Object(result), json!({"a": true, "b": false}));
		let error = validate_track_properties(
			&[def("n", PropertyType::Number, false, None)],
			Some(&props(json!({"n": "abc"}))),
		)
		.unwrap_err();
		assert_eq!(error, "Property \"n\" must be a number.");
	}

	#[test]
	fn caps_how_many_how_big_and_how_nested_properties_are() {
		let too_many: Map<String, Value> = (0..101).map(|i| (format!("k{i}"), json!(i))).collect();
		let too_deep = props(json!({"a": {"b": {"c": {"d": {"e": 1}}}}}));
		let too_big = props(json!({"blob": "x".repeat(17 * 1024)}));
		let long_key = props(json!({"k".repeat(129): 1}));
		for properties in [too_many, too_deep, too_big, long_key] {
			assert!(validate_track_properties(&[], Some(&properties)).is_err());
		}
		let fits = props(json!({"a": {"b": {"c": 1}}, "list": [1, 2, 3]}));
		assert!(validate_track_properties(&[], Some(&fits)).is_ok());
	}
}
