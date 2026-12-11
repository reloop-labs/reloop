//! Public API shape of an automation (`lib/automation/steps.ts`): named steps
//! plus the connections between them. It's stored as the dashboard's canvas
//! graph, so these helpers convert both ways.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;

use super::{
	AutomationGraph, GraphEdge, GraphNode, Position, TRIGGER_NODE_ID,
	condition::{self, ConditionConfig},
	find_trigger_node, has_cycle, parse_delay_data,
};
use crate::{custom_event::key::ensure_trigger_prefix, js};

pub const STEP_TYPES: [&str; 4] = ["trigger", "send_email", "delay", "condition"];

/// A step as it arrives over the API (configs are checked here, so every
/// problem comes back in one readable error).
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct StepInput {
	/// Unique key for this step, used by connections (1-64 letters, numbers, _ or -).
	pub key: String,
	/// "trigger", "send_email", "delay" or "condition".
	#[serde(rename = "type")]
	pub step_type: String,
	/// trigger: { eventName }. send_email: { template: { id }, from?, subject? }. delay: { amount, unit }. condition: { type: "rule", field, operator, value } or { type: "and" | "or", rules }.
	#[serde(default)]
	#[schema(value_type = Option<Object>)]
	pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ConnectionInput {
	/// Key of the step this connection leaves.
	pub from: String,
	/// Key of the step it leads to.
	pub to: String,
	/// "default" (the default), or "condition_met" / "condition_not_met" from a condition step.
	#[serde(rename = "type", default)]
	pub connection_type: Option<String>,
}

/// A step as the API returns it.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AutomationStep {
	pub key: String,
	#[serde(rename = "type")]
	pub step_type: String,
	#[schema(value_type = Object)]
	pub config: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionType {
	Default,
	ConditionMet,
	ConditionNotMet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct AutomationConnection {
	pub from: String,
	pub to: String,
	#[serde(rename = "type")]
	pub connection_type: ConnectionType,
}

fn is_valid_key(key: &str) -> bool {
	(1..=64).contains(&key.len())
		&& key
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Builds a step's node data from its config; pushes problems to `errors`.
fn config_to_data(step: &StepInput, errors: &mut Vec<String>) -> Map<String, Value> {
	let empty = Map::new();
	let config = step.config.as_ref().unwrap_or(&empty);
	let at = format!("Step \"{}\"", step.key);
	let mut data = Map::new();

	match step.step_type.as_str() {
		"trigger" => {
			// `event_name` too, for clients that send snake_case.
			let event_name = js::trimmed_str(config.get("eventName"))
				.or_else(|| js::trimmed_str(config.get("event_name")));
			match event_name.filter(|name| !name.is_empty()) {
				Some(name) => {
					data.insert("eventKey".into(), ensure_trigger_prefix(name).into());
				}
				None => errors.push(format!("{at}: config.eventName is required.")),
			}
		}
		"send_email" => {
			let template_id = config
				.get("template")
				.and_then(Value::as_object)
				.and_then(|template| js::trimmed_str(template.get("id")));
			let template_id = template_id.filter(|id| !id.is_empty());
			if template_id.is_none() {
				errors.push(format!("{at}: config.template.id is required."));
			}
			// `templateId ?? ""`: an all-blank id stays "" (and is an error).
			let stored = js::trimmed_str(
				config
					.get("template")
					.and_then(Value::as_object)
					.and_then(|t| t.get("id")),
			)
			.unwrap_or("");
			data.insert("templateId".into(), stored.into());
			for field in ["from", "subject"] {
				if let Some(value) = js::trimmed_str(config.get(field)).filter(|v| !v.is_empty()) {
					data.insert(field.into(), value.into());
				}
			}
		}
		"delay" => {
			let raw_amount = config.get("amount");
			let amount = js::number(raw_amount);
			let unit = config.get("unit");
			let amount_ok = raw_amount.is_some() && amount.is_finite() && amount >= 0.0;
			if !amount_ok {
				errors.push(format!(
					"{at}: config.amount must be a number of 0 or more."
				));
			}
			let unit_name = unit.and_then(Value::as_str);
			match unit_name.and_then(super::DelayUnit::parse) {
				None => errors.push(format!(
					"{at}: config.unit must be \"minutes\", \"hours\" or \"days\"."
				)),
				Some(unit) if amount.is_finite() && amount >= 0.0 => {
					// Same cap the engine enforces (365 days).
					let check =
						json!({ "amount": js::number_value(amount), "unit": unit.as_str() });
					if let Err(e) = parse_delay_data(check.as_object().unwrap_or(&Map::new())) {
						errors.push(format!("{at}: {e}."));
					}
				}
				Some(_) => {}
			}
			data.insert("amount".into(), js::number_value(amount));
			if let Some(unit) = unit {
				data.insert("unit".into(), unit.clone());
			}
		}
		"condition" => match condition::parse_condition_data(config) {
			Ok(ConditionConfig::Rule(rule)) => {
				// A single rule is stored flat, the way the dashboard edits it.
				data.insert("field".into(), rule.field.into());
				data.insert("operator".into(), rule.operator.into());
				data.insert("value".into(), rule.value);
			}
			Ok(group) => {
				if let Value::Object(map) = serde_json::to_value(group).unwrap_or(Value::Null) {
					data = map;
				}
			}
			Err(e) => errors.push(format!("{at}: {e}")),
		},
		_ => {}
	}
	data
}

/// Turns API steps + connections into the stored graph, or every problem
/// (not just the first) when the input isn't a flow the dashboard can draw
/// and the engine can run.
pub fn steps_to_graph(
	steps: &[StepInput],
	connections: &[ConnectionInput],
) -> Result<AutomationGraph, Vec<String>> {
	let mut errors = Vec::new();
	let mut by_key: HashMap<&str, &StepInput> = HashMap::new();
	let mut ordered: Vec<&StepInput> = Vec::new();

	for step in steps {
		if !is_valid_key(&step.key) {
			errors.push(format!(
				"Step key \"{}\" must be 1-64 letters, numbers, \"_\" or \"-\".",
				step.key
			));
			continue;
		}
		if by_key.contains_key(step.key.as_str()) {
			errors.push(format!("Step key \"{}\" is used more than once.", step.key));
			continue;
		}
		if !STEP_TYPES.contains(&step.step_type.as_str()) {
			errors.push(format!(
				"Step \"{}\": type must be one of {}.",
				step.key,
				STEP_TYPES.join(", ")
			));
		}
		by_key.insert(&step.key, step);
		ordered.push(step);
	}

	let triggers: Vec<&StepInput> = steps.iter().filter(|s| s.step_type == "trigger").collect();
	if triggers.len() != 1 {
		errors.push("Add exactly one step with type \"trigger\".".into());
	}
	let trigger_key = triggers.first().map(|s| s.key.as_str());
	for step in steps {
		// The trigger is stored under a fixed id the dashboard relies on.
		if step.key == TRIGGER_NODE_ID && step.step_type != "trigger" {
			errors.push(format!(
				"Step key \"{TRIGGER_NODE_ID}\" is reserved for the trigger step."
			));
		}
	}

	let node_id = |key: &str| -> String {
		if Some(key) == trigger_key {
			TRIGGER_NODE_ID.to_string()
		} else {
			key.to_string()
		}
	};
	let mut nodes = Vec::with_capacity(ordered.len());
	for step in &ordered {
		let mut data = config_to_data(step, &mut errors);
		if step.step_type == "trigger" {
			data.insert("key".into(), step.key.clone().into());
		}
		nodes.push(GraphNode {
			id: node_id(&step.key),
			node_type: step.step_type.clone(),
			// The dashboard lays steps out itself.
			position: Position::new(0, 0),
			data,
		});
	}

	let mut edges = Vec::new();
	let mut outgoing: HashSet<(String, &str)> = HashSet::new();
	let mut incoming: HashSet<&str> = HashSet::new();
	for connection in connections {
		let (from, to) = (connection.from.as_str(), connection.to.as_str());
		let label = format!("Connection \"{from}\" → \"{to}\"");
		let source = by_key.get(from);
		let target = by_key.get(to);
		if source.is_none() {
			errors.push(format!("{label}: no step with key \"{from}\"."));
		}
		if target.is_none() {
			errors.push(format!("{label}: no step with key \"{to}\"."));
		}
		let (Some(source), Some(target)) = (source, target) else {
			continue;
		};
		if from == to {
			errors.push(format!("{label}: a step can't connect to itself."));
			continue;
		}
		if target.step_type == "trigger" {
			errors.push(format!("{label}: nothing can connect into the trigger."));
			continue;
		}

		let kind = connection.connection_type.as_deref().unwrap_or("default");
		let branch = if source.step_type == "condition" {
			match kind {
				"condition_met" => Some("yes"),
				"condition_not_met" => Some("no"),
				_ => {
					errors.push(format!(
						"{label}: connections from a condition need type \"condition_met\" or \"condition_not_met\"."
					));
					continue;
				}
			}
		} else {
			if kind != "default" {
				errors.push(format!(
					"{label}: type must be \"default\" (only a condition has \"condition_met\" / \"condition_not_met\")."
				));
				continue;
			}
			None
		};

		let exit = (from.to_string(), branch.unwrap_or(""));
		if outgoing.contains(&exit) {
			errors.push(match branch {
				Some(_) => format!("Step \"{from}\" has more than one \"{kind}\" connection."),
				None => format!("Step \"{from}\" has more than one next step."),
			});
			continue;
		}
		if incoming.contains(to) {
			errors.push(format!(
				"Step \"{to}\" has more than one incoming connection."
			));
			continue;
		}
		outgoing.insert(exit);
		incoming.insert(to);

		let source_id = node_id(from);
		let target_id = node_id(to);
		let mut data = Map::new();
		data.insert(
			"tone".into(),
			if branch == Some("yes") {
				"accent"
			} else {
				"default"
			}
			.into(),
		);
		if let Some(branch) = branch {
			data.insert("branch".into(), branch.into());
		}
		edges.push(GraphEdge {
			id: format!("e_{source_id}_{target_id}"),
			source: source_id,
			target: target_id,
			source_handle: branch.map(|b| Some(b.to_string())),
			target_handle: None,
			edge_type: Some("flow".into()),
			data: Some(data),
		});
	}

	if has_cycle(&edges) {
		errors.push("Connections can't loop back to an earlier step.".into());
	}

	if errors.is_empty() {
		Ok(AutomationGraph { nodes, edges })
	} else {
		Err(errors)
	}
}

/// A stored condition as API config (an unfinished one comes back as-is).
fn read_condition(data: &Map<String, Value>) -> Value {
	match condition::parse_condition_data(data) {
		Ok(config) => serde_json::to_value(config).unwrap_or(Value::Null),
		Err(_) => {
			let mut rule = Map::new();
			rule.insert("type".into(), "rule".into());
			rule.insert(
				"field".into(),
				js::trimmed_str(data.get("field")).unwrap_or("").into(),
			);
			// `data.operator ?? ""`: whatever was stored.
			rule.insert(
				"operator".into(),
				match data.get("operator") {
					None | Some(Value::Null) => Value::from(""),
					Some(other) => other.clone(),
				},
			);
			match data.get("value") {
				None => {}
				Some(Value::String(s)) if s.is_empty() => {}
				Some(value) => {
					rule.insert("value".into(), value.clone());
				}
			}
			Value::Object(rule)
		}
	}
}

/// Step key of a stored node (the trigger keeps the key it was created with).
fn key_of(node: &GraphNode) -> String {
	match node.data.get("key").and_then(Value::as_str) {
		Some(key) if node.is("trigger") => key.to_string(),
		_ => node.id.clone(),
	}
}

/// `str(a) || str(b) || ""`.
fn first_text<'a>(data: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
	keys.iter()
		.filter_map(|key| js::trimmed_str(data.get(*key)))
		.find(|s| !s.is_empty())
		.unwrap_or("")
}

/// Reads the stored graph back as API steps + connections.
pub fn graph_to_steps(graph: &AutomationGraph) -> (Vec<AutomationStep>, Vec<AutomationConnection>) {
	let mut keys: HashMap<&str, String> = HashMap::new();
	let mut steps = Vec::new();

	for node in &graph.nodes {
		let data = &node.data;
		let key = key_of(node);
		let config = match node.node_type.as_str() {
			"trigger" => json!({ "eventName": first_text(data, &["eventKey", "eventId"]) }),
			"send_email" => {
				let mut config = Map::new();
				config.insert(
					"template".into(),
					json!({ "id": js::trimmed_str(data.get("templateId")).unwrap_or("") }),
				);
				for field in ["from", "subject"] {
					if let Some(value) = js::trimmed_str(data.get(field)).filter(|v| !v.is_empty())
					{
						config.insert(field.into(), value.into());
					}
				}
				Value::Object(config)
			}
			"delay" => {
				let mut config = Map::new();
				config.insert(
					"amount".into(),
					js::number_value(js::number(data.get("amount"))),
				);
				// `unit: data.unit`: left out of the JSON when undefined.
				if let Some(unit) = data.get("unit") {
					config.insert("unit".into(), unit.clone());
				}
				Value::Object(config)
			}
			"condition" => read_condition(data),
			// UI-only nodes (e.g. an unsaved "add step" placeholder) aren't steps.
			_ => continue,
		};
		keys.insert(&node.id, key.clone());
		steps.push(AutomationStep {
			key,
			step_type: node.node_type.clone(),
			config,
		});
	}

	if let Some(trigger) = find_trigger_node(graph) {
		keys.entry(&trigger.id).or_insert_with(|| key_of(trigger));
	}

	let connections = graph
		.edges
		.iter()
		.filter_map(|edge| {
			let from = keys.get(edge.source.as_str())?;
			let to = keys.get(edge.target.as_str())?;
			let branch = match edge.source_handle() {
				Some(handle @ ("yes" | "no")) => Some(handle),
				_ => edge.data_branch(),
			};
			let connection_type = match branch {
				Some("yes") => ConnectionType::ConditionMet,
				Some("no") => ConnectionType::ConditionNotMet,
				_ => ConnectionType::Default,
			};
			Some(AutomationConnection {
				from: from.clone(),
				to: to.clone(),
				connection_type,
			})
		})
		.collect();

	(steps, connections)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn step(key: &str, step_type: &str, config: Value) -> StepInput {
		StepInput {
			key: key.into(),
			step_type: step_type.into(),
			config: config.as_object().cloned(),
		}
	}

	fn connection(from: &str, to: &str, kind: Option<&str>) -> ConnectionInput {
		ConnectionInput {
			from: from.into(),
			to: to.into(),
			connection_type: kind.map(Into::into),
		}
	}

	fn welcome() -> (Vec<StepInput>, Vec<ConnectionInput>) {
		(
			vec![
				step("start", "trigger", json!({"eventName": "user.created"})),
				step(
					"check_plan",
					"condition",
					json!({"type": "rule", "field": "event.plan", "operator": "eq", "value": "pro"}),
				),
				step("pro", "send_email", json!({"template": {"id": "tpl_pro"}})),
				step("wait", "delay", json!({"amount": 1, "unit": "days"})),
				step(
					"free",
					"send_email",
					json!({"template": {"id": "tpl_free"}}),
				),
			],
			vec![
				connection("start", "check_plan", Some("default")),
				connection("check_plan", "pro", Some("condition_met")),
				connection("check_plan", "wait", Some("condition_not_met")),
				connection("wait", "free", None),
			],
		)
	}

	#[test]
	fn builds_the_stored_graph_the_dashboard_and_engine_use() {
		let (steps, connections) = welcome();
		let graph = steps_to_graph(&steps, &connections).unwrap();
		// The trigger always lives under the fixed "trigger" id, and event
		// keys get the "trigger." prefix every stored key has.
		let trigger = graph.nodes.iter().find(|n| n.is("trigger")).unwrap();
		assert_eq!(trigger.id, "trigger");
		assert_eq!(
			Value::Object(trigger.data.clone()),
			json!({"eventKey": "trigger.user.created", "key": "start"})
		);
		// A single rule is stored flat, like the dashboard writes it.
		let check = graph.nodes.iter().find(|n| n.id == "check_plan").unwrap();
		assert_eq!(
			Value::Object(check.data.clone()),
			json!({"field": "event.plan", "operator": "eq", "value": "pro"})
		);
		let pro = graph.nodes.iter().find(|n| n.id == "pro").unwrap();
		assert_eq!(
			Value::Object(pro.data.clone()),
			json!({"templateId": "tpl_pro"})
		);
		let shape: Vec<(&str, &str, Option<&str>)> = graph
			.edges
			.iter()
			.map(|e| (e.source.as_str(), e.target.as_str(), e.source_handle()))
			.collect();
		assert_eq!(
			shape,
			vec![
				("trigger", "check_plan", None),
				("check_plan", "pro", Some("yes")),
				("check_plan", "wait", Some("no")),
				("wait", "free", None),
			]
		);
		assert_eq!(
			serde_json::to_value(&graph.edges[1]).unwrap(),
			json!({
				"id": "e_check_plan_pro", "source": "check_plan", "target": "pro",
				"sourceHandle": "yes", "type": "flow",
				"data": {"tone": "accent", "branch": "yes"}
			})
		);
	}

	#[test]
	fn round_trips_through_graph_to_steps() {
		let (steps, connections) = welcome();
		let graph = steps_to_graph(&steps, &connections).unwrap();
		let (back, links) = graph_to_steps(&graph);
		let keys: Vec<&str> = back.iter().map(|s| s.key.as_str()).collect();
		assert_eq!(keys, ["start", "check_plan", "pro", "wait", "free"]);
		assert_eq!(
			serde_json::to_value(&back[1]).unwrap(),
			json!({
				"key": "check_plan", "type": "condition",
				"config": {"type": "rule", "field": "event.plan", "operator": "eq", "value": "pro"}
			})
		);
		assert_eq!(
			serde_json::to_value(&back[3]).unwrap()["config"],
			json!({"amount": 1, "unit": "days"})
		);
		assert_eq!(
			serde_json::to_value(&links).unwrap(),
			json!([
				{"from": "start", "to": "check_plan", "type": "default"},
				{"from": "check_plan", "to": "pro", "type": "condition_met"},
				{"from": "check_plan", "to": "wait", "type": "condition_not_met"},
				{"from": "wait", "to": "free", "type": "default"},
			])
		);
	}

	#[test]
	fn accepts_event_name_and_and_or_conditions() {
		let graph = steps_to_graph(
			&[
				step("start", "trigger", json!({"event_name": "order.paid"})),
				step(
					"big",
					"condition",
					json!({"type": "or", "rules": [
						{"type": "rule", "field": "event.amount", "operator": "gte", "value": 100},
						{"type": "rule", "field": "contact.plan", "operator": "eq", "value": "pro"}
					]}),
				),
			],
			&[connection("start", "big", None)],
		)
		.unwrap();
		assert_eq!(graph.nodes[0].data["eventKey"], "trigger.order.paid");
		assert_eq!(graph.nodes[1].data["type"], "or");
	}

	#[test]
	fn reports_every_problem_at_once() {
		let errors = steps_to_graph(
			&[
				step("start", "trigger", json!({})),
				step("start", "delay", json!({"amount": 1, "unit": "days"})),
				step(
					"check",
					"condition",
					json!({"field": "event.plan", "operator": "eq"}),
				),
				step("mail", "send_email", json!({})),
				StepInput {
					key: "x".into(),
					step_type: "sms".into(),
					config: None,
				},
			],
			&[
				connection("start", "check", None),
				connection("check", "mail", Some("default")),
				connection("start", "nope", None),
			],
		)
		.unwrap_err();
		let all = errors.join("\n");
		for expected in [
			"config.eventName is required",
			"\"start\" is used more than once",
			"needs a value",
			"config.template.id is required",
			"type must be one of",
			"need type \"condition_met\" or \"condition_not_met\"",
			"no step with key \"nope\"",
		] {
			assert!(all.contains(expected), "missing {expected:?} in {all}");
		}
	}

	#[test]
	fn rejects_shapes_the_dashboard_cant_draw() {
		let steps = vec![
			step("start", "trigger", json!({"eventName": "e"})),
			step("a", "delay", json!({"amount": 1, "unit": "hours"})),
			step("b", "delay", json!({"amount": 1, "unit": "hours"})),
		];
		let two_next = steps_to_graph(
			&steps,
			&[
				connection("start", "a", None),
				connection("start", "b", None),
			],
		)
		.unwrap_err();
		assert!(two_next.contains(&"Step \"start\" has more than one next step.".to_string()));
		let looped = steps_to_graph(
			&steps,
			&[
				connection("start", "a", None),
				connection("a", "b", None),
				connection("b", "a", None),
			],
		);
		assert!(looped.is_err());
		let no_trigger = steps_to_graph(&steps[1..], &[]).unwrap_err();
		assert!(no_trigger.contains(&"Add exactly one step with type \"trigger\".".to_string()));
	}

	#[test]
	fn caps_a_delay_step_at_365_days() {
		let errors = steps_to_graph(
			&[
				step("start", "trigger", json!({"eventName": "e"})),
				step("wait", "delay", json!({"amount": 400, "unit": "days"})),
			],
			&[connection("start", "wait", None)],
		)
		.unwrap_err();
		assert!(errors.contains(&"Step \"wait\": Delay can be at most 365 days.".to_string()));
	}

	#[test]
	fn reads_unfinished_and_ui_only_nodes() {
		let graph = AutomationGraph {
			nodes: vec![
				GraphNode::new("trigger", "trigger", json!({})),
				GraphNode::new(
					"c",
					"condition",
					json!({"field": " plan ", "operator": "eq"}),
				),
				GraphNode::new("w", "delay", json!({})),
				GraphNode::new("ph", "placeholder", json!({})),
			],
			edges: vec![
				GraphEdge::new("e1", "trigger", "c"),
				GraphEdge::new("e2", "c", "ph"),
			],
		};
		let (steps, connections) = graph_to_steps(&graph);
		assert_eq!(steps.len(), 3);
		assert_eq!(steps[0].config, json!({"eventName": ""}));
		assert_eq!(
			steps[1].config,
			json!({"type": "rule", "field": "plan", "operator": "eq"})
		);
		assert_eq!(steps[2].config, json!({"amount": null}));
		assert_eq!(connections.len(), 1);
	}
}
