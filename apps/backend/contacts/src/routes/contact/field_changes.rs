//! Field-level changes recorded in a contact's audit entry
//! (`utils/contact-field-changes.ts`, `computeContactFieldChanges`).

use serde::Serialize;
use serde_json::{Map, Value};

/// `{field, from, to, label}`; `from` / `to` are a string, a number or null.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FieldChange {
	pub field: String,
	pub from: Value,
	pub to: Value,
	pub label: String,
}

impl FieldChange {
	pub fn new(field: &str, from: Value, to: Value, label: &str) -> Self {
		Self {
			field: field.into(),
			from,
			to,
			label: label.into(),
		}
	}
}

/// `normalizeComparable`: absent, null and "" are all null.
fn comparable(value: Option<&Value>) -> Value {
	match value {
		None | Some(Value::Null) => Value::Null,
		Some(Value::String(s)) if s.is_empty() => Value::Null,
		Some(other) => other.clone(),
	}
}

/// `===` on strings and numbers (`5 === 5.0`).
fn same(a: &Value, b: &Value) -> bool {
	match (a, b) {
		(Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
		_ => a == b,
	}
}

/// The contact before the update.
pub struct Snapshot<'a> {
	pub email: &'a str,
	pub first_name: Option<&'a str>,
	pub last_name: Option<&'a str>,
	pub status: &'a str,
	pub properties: &'a Map<String, Value>,
}

/// The fields a PATCH sets (`None`: not in the body).
pub struct Patch<'a> {
	pub email: Option<&'a str>,
	pub first_name: Option<&'a str>,
	pub last_name: Option<&'a str>,
	pub status: Option<&'a str>,
	pub properties: Option<&'a Map<String, Value>>,
}

/// Diffs only the fields present in the patch.
pub fn compute(before: &Snapshot, patch: &Patch) -> Vec<FieldChange> {
	let mut changes = Vec::new();
	let text = |s: Option<&str>| s.map(|s| Value::String(s.to_string()));
	let core = [
		("email", "Email", Some(before.email), patch.email),
		(
			"firstName",
			"First name",
			before.first_name,
			patch.first_name,
		),
		("lastName", "Last name", before.last_name, patch.last_name),
		("status", "Status", Some(before.status), patch.status),
	];
	for (field, label, from, to) in core {
		let Some(to) = to else { continue };
		let from = comparable(text(from).as_ref());
		let to = comparable(Some(&Value::String(to.to_string())));
		if !same(&from, &to) {
			changes.push(FieldChange::new(field, from, to, label));
		}
	}
	if let Some(properties) = patch.properties {
		for (name, value) in properties {
			let from = comparable(before.properties.get(name));
			let to = comparable(Some(value));
			if !same(&from, &to) {
				changes.push(FieldChange::new(
					&format!("properties.{name}"),
					from,
					to,
					name,
				));
			}
		}
	}
	changes
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn only_changed_patch_fields_are_recorded() {
		let before_props = json!({"plan": "free", "seats": 5});
		let patch_props = json!({"plan": "pro", "seats": 5, "new": ""});
		let changes = compute(
			&Snapshot {
				email: "a@b.co",
				first_name: None,
				last_name: Some("Doe"),
				status: "subscribed",
				properties: before_props.as_object().unwrap(),
			},
			&Patch {
				email: Some("a@b.co"),
				first_name: Some(""),
				last_name: Some("Roe"),
				status: Some("blocked"),
				properties: Some(patch_props.as_object().unwrap()),
			},
		);
		assert_eq!(
			serde_json::to_value(&changes).unwrap(),
			json!([
				{"field": "lastName", "from": "Doe", "to": "Roe", "label": "Last name"},
				{"field": "status", "from": "subscribed", "to": "blocked", "label": "Status"},
				{"field": "properties.plan", "from": "free", "to": "pro", "label": "plan"},
			])
		);
	}

	#[test]
	fn a_number_and_its_string_differ() {
		let before = json!({"n": "5"});
		let patch = json!({"n": 5});
		let changes = compute(
			&Snapshot {
				email: "a@b.co",
				first_name: None,
				last_name: None,
				status: "subscribed",
				properties: before.as_object().unwrap(),
			},
			&Patch {
				email: None,
				first_name: None,
				last_name: None,
				status: None,
				properties: Some(patch.as_object().unwrap()),
			},
		);
		assert_eq!(changes.len(), 1);
	}
}
