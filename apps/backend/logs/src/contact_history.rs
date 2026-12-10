//! Pure helpers that shape contact audit rows for the contact detail
//! timeline. The field vocabulary is the contacts service's.

use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ContactHistoryChange {
	pub field: String,
	#[schema(schema_with = crate::models::string_number_or_null, required = true)]
	pub from: Value,
	#[schema(schema_with = crate::models::string_number_or_null, required = true)]
	pub to: Value,
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(nullable = false)]
	pub label: Option<String>,
}

const CORE_FIELDS: [&str; 4] = ["email", "firstName", "lastName", "status"];

fn field_label(field: &str) -> String {
	match field {
		"email" => "Email".into(),
		"firstName" => "First name".into(),
		"lastName" => "Last name".into(),
		"status" => "Status".into(),
		"group" => "Group".into(),
		"channel" => "Channel".into(),
		"channel_subscription" => "Subscription".into(),
		_ => field
			.strip_prefix("properties.")
			.unwrap_or(field)
			.to_string(),
	}
}

pub fn title_for_contact_action(action: &str) -> String {
	match action {
		"created" => "Contact created".into(),
		"updated" => "Contact updated".into(),
		"deleted" => "Contact deleted".into(),
		"added_to_group" => "Added to group".into(),
		"removed_from_group" => "Removed from group".into(),
		"added_to_channel" => "Added to channel".into(),
		"updated_channel" => "Channel subscription updated".into(),
		_ => format!("Contact {}", action.replace('_', " ")),
	}
}

pub fn summary_from_changes(changes: Option<&[ContactHistoryChange]>) -> Option<String> {
	let changes = changes.filter(|changes| !changes.is_empty())?;
	Some(
		changes
			.iter()
			.map(|change| change.label.as_deref().unwrap_or(&change.field))
			.collect::<Vec<_>>()
			.join(", "),
	)
}

fn as_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
	value.and_then(Value::as_object)
}

/// `String(value)` in JavaScript, for the JSON values a body can hold.
fn js_string(value: &Value) -> String {
	match value {
		Value::Null => "null".into(),
		Value::Bool(b) => b.to_string(),
		Value::Number(n) => n.to_string(),
		Value::String(s) => s.clone(),
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => js_string(other),
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".into(),
	}
}

fn normalize_change_value(value: Option<&Value>) -> Value {
	match value {
		None | Some(Value::Null) => Value::Null,
		Some(Value::String(s)) if s.is_empty() => Value::Null,
		Some(value @ (Value::String(_) | Value::Number(_))) => value.clone(),
		Some(other) => Value::String(js_string(other)),
	}
}

/// Object keys in the order JavaScript sees them after reading a `jsonb`
/// column: integer-like keys ascending, then the rest in `jsonb` order
/// (shorter first, then bytewise).
fn js_key_order(object: &Map<String, Value>) -> Vec<(&String, &Value)> {
	let index = |key: &str| -> Option<u32> {
		let canonical = !key.is_empty() && (key == "0" || !key.starts_with('0'));
		key.parse::<u32>()
			.ok()
			.filter(|n| canonical && key.bytes().all(|b| b.is_ascii_digit()) && *n < u32::MAX)
	};
	let mut entries: Vec<(&String, &Value)> = object.iter().collect();
	entries.sort_by(|(a, _), (b, _)| match (index(a), index(b)) {
		(Some(a), Some(b)) => a.cmp(&b),
		(Some(_), None) => std::cmp::Ordering::Less,
		(None, Some(_)) => std::cmp::Ordering::Greater,
		(None, None) => (a.len(), a.as_bytes()).cmp(&(b.len(), b.as_bytes())),
	});
	entries
}

fn parse_stored_changes(
	metadata: Option<&Map<String, Value>>,
) -> Option<Vec<ContactHistoryChange>> {
	let raw = metadata?.get("changes")?.as_array()?;
	let changes: Vec<ContactHistoryChange> = raw
		.iter()
		.filter_map(Value::as_object)
		.filter_map(|row| {
			let field = row.get("field")?.as_str()?;
			Some(ContactHistoryChange {
				field: field.to_string(),
				from: normalize_change_value(row.get("from")),
				to: normalize_change_value(row.get("to")),
				label: Some(match row.get("label") {
					Some(Value::String(label)) => label.clone(),
					_ => field_label(field),
				}),
			})
		})
		.collect();
	(!changes.is_empty()).then_some(changes)
}

/// The first value that is a non-empty string (`typeof x === "string" && x`).
fn first_string<'a>(candidates: &[Option<&'a Value>]) -> Option<&'a str> {
	candidates
		.iter()
		.flatten()
		.filter_map(|value| value.as_str())
		.find(|value| !value.is_empty())
}

fn derive_from_request_body(
	body: Option<&Map<String, Value>>,
	action: &str,
	metadata: Option<&Map<String, Value>>,
) -> Option<Vec<ContactHistoryChange>> {
	let meta = |key: &str| metadata.and_then(|m| m.get(key));
	let from_body = |key: &str| body.and_then(|b| b.get(key));

	match action {
		"updated" | "created" => {
			let body = body?;
			let mut changes: Vec<ContactHistoryChange> = CORE_FIELDS
				.iter()
				.filter(|field| body.contains_key(**field))
				.map(|field| ContactHistoryChange {
					field: field.to_string(),
					from: Value::Null,
					to: normalize_change_value(body.get(*field)),
					label: Some(field_label(field)),
				})
				.collect();
			if let Some(properties) = as_record(body.get("properties")) {
				for (name, value) in js_key_order(properties) {
					changes.push(ContactHistoryChange {
						field: format!("properties.{name}"),
						from: Value::Null,
						to: normalize_change_value(Some(value)),
						label: Some(name.clone()),
					});
				}
			}
			(!changes.is_empty()).then_some(changes)
		}
		"added_to_group" | "removed_from_group" => {
			let group_name =
				first_string(&[meta("groupName"), meta("name"), from_body("groupName")]);
			let group_id = first_string(&[meta("groupId"), from_body("group_id")]);
			let label = group_name.or(group_id)?;
			let label = Value::String(label.to_string());
			let (from, to) = if action == "removed_from_group" {
				(label, Value::Null)
			} else {
				(Value::Null, label)
			};
			Some(vec![ContactHistoryChange {
				field: "group".into(),
				from,
				to,
				label: Some("Group".into()),
			}])
		}
		"added_to_channel" | "updated_channel" => {
			let channel_name = first_string(&[meta("channelName"), meta("name")]);
			let channel_id = first_string(&[meta("channelId"), from_body("channel_id")]);
			let subscription = first_string(&[
				meta("subscription"),
				meta("status"),
				from_body("subscription"),
			]);
			let mut changes = Vec::new();
			if let Some(label) = channel_name.or(channel_id) {
				changes.push(ContactHistoryChange {
					field: "channel".into(),
					from: Value::Null,
					to: Value::String(label.to_string()),
					label: Some("Channel".into()),
				});
			}
			if let Some(subscription) = subscription {
				changes.push(ContactHistoryChange {
					field: "channel_subscription".into(),
					from: Value::Null,
					to: Value::String(subscription.to_string()),
					label: Some("Subscription".into()),
				});
			}
			(!changes.is_empty()).then_some(changes)
		}
		_ => None,
	}
}

/// Changes stored in `metadata.changes`, else derived from the request body
/// (the row's, or `requestDetails.requestBody`).
pub fn resolve_contact_history_changes(
	action: &str,
	metadata: &Value,
	request_body: &Value,
	request_details: &Value,
) -> Option<Vec<ContactHistoryChange>> {
	let meta = metadata.as_object();
	if let Some(stored) = parse_stored_changes(meta) {
		return Some(stored);
	}
	let body = request_body.as_object().or_else(|| {
		as_record(
			request_details
				.as_object()
				.and_then(|d| d.get("requestBody")),
		)
	});
	derive_from_request_body(body, action, meta)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn change(field: &str, from: Value, to: Value, label: &str) -> ContactHistoryChange {
		ContactHistoryChange {
			field: field.into(),
			from,
			to,
			label: Some(label.into()),
		}
	}

	#[test]
	fn prefers_stored_metadata_changes() {
		let changes = resolve_contact_history_changes(
			"updated",
			&json!({"changes": [{"field": "firstName", "from": "Ada", "to": "Grace", "label": "First name"}]}),
			&json!({"firstName": "Grace"}),
			&Value::Null,
		);
		assert_eq!(
			changes,
			Some(vec![change(
				"firstName",
				json!("Ada"),
				json!("Grace"),
				"First name"
			)])
		);
	}

	#[test]
	fn derives_changes_from_request_body_when_metadata_missing() {
		let changes = resolve_contact_history_changes(
			"updated",
			&json!({}),
			&json!({"firstName": "Grace", "status": "blocked"}),
			&Value::Null,
		);
		assert_eq!(
			changes,
			Some(vec![
				change("firstName", Value::Null, json!("Grace"), "First name"),
				change("status", Value::Null, json!("blocked"), "Status"),
			])
		);
	}

	#[test]
	fn titles_known_actions() {
		assert_eq!(title_for_contact_action("updated"), "Contact updated");
		assert_eq!(title_for_contact_action("added_to_group"), "Added to group");
		assert_eq!(
			title_for_contact_action("status_changed"),
			"Contact status changed"
		);
	}

	#[test]
	fn falls_back_to_request_details_body_and_properties_in_jsonb_order() {
		let changes = resolve_contact_history_changes(
			"created",
			&Value::Null,
			&json!("not an object"),
			&json!({"requestBody": {"email": "", "properties": {"plan": true, "zz": [1, null, "x"], "a": {"b": 1}, "10": 5, "2": 7}}}),
		)
		.unwrap();
		let fields: Vec<&str> = changes.iter().map(|c| c.field.as_str()).collect();
		assert_eq!(
			fields,
			[
				"email",
				"properties.2",
				"properties.10",
				"properties.a",
				"properties.zz",
				"properties.plan"
			]
		);
		assert_eq!(changes[0].to, Value::Null);
		assert_eq!(changes[3].to, json!("[object Object]"));
		assert_eq!(changes[4].to, json!("1,,x"));
		assert_eq!(changes[5].to, json!("true"));
		assert_eq!(changes[5].label.as_deref(), Some("plan"));
	}

	#[test]
	fn group_and_channel_actions() {
		assert_eq!(
			resolve_contact_history_changes(
				"removed_from_group",
				&json!({"groupName": "", "name": "VIP"}),
				&Value::Null,
				&Value::Null
			),
			Some(vec![change("group", json!("VIP"), Value::Null, "Group")])
		);
		assert_eq!(
			resolve_contact_history_changes(
				"added_to_group",
				&json!({}),
				&json!({"group_id": "grp_1"}),
				&Value::Null
			),
			Some(vec![change("group", Value::Null, json!("grp_1"), "Group")])
		);
		assert_eq!(
			resolve_contact_history_changes("added_to_group", &json!({}), &json!({}), &Value::Null),
			None
		);
		assert_eq!(
			resolve_contact_history_changes(
				"updated_channel",
				&json!({"channelId": "ch_1", "status": "unsubscribed"}),
				&Value::Null,
				&Value::Null
			),
			Some(vec![
				change("channel", Value::Null, json!("ch_1"), "Channel"),
				change(
					"channel_subscription",
					Value::Null,
					json!("unsubscribed"),
					"Subscription"
				),
			])
		);
		assert_eq!(
			resolve_contact_history_changes("deleted", &json!({}), &json!({}), &Value::Null),
			None
		);
	}

	#[test]
	fn summaries_join_labels() {
		assert_eq!(summary_from_changes(None), None);
		assert_eq!(summary_from_changes(Some(&[])), None);
		let changes = [
			change("firstName", Value::Null, json!("A"), "First name"),
			ContactHistoryChange {
				field: "x".into(),
				from: Value::Null,
				to: Value::Null,
				label: None,
			},
		];
		assert_eq!(
			summary_from_changes(Some(&changes)).as_deref(),
			Some("First name, x")
		);
	}

	#[test]
	fn stored_labels_default_to_the_field_label() {
		let changes = resolve_contact_history_changes(
			"updated",
			&json!({"changes": [{"field": "properties.plan", "from": 1, "to": false}, {"nofield": 1}]}),
			&Value::Null,
			&Value::Null,
		)
		.unwrap();
		assert_eq!(
			changes,
			[change("properties.plan", json!(1), json!("false"), "plan")]
		);
	}
}
