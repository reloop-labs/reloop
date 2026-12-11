//! Condition steps (`lib/automation/condition.ts`): parsing a step's config
//! into a rule or an `and`/`or` group, and evaluating it against the run's
//! variables (`contact.email`, `trigger.plan`, `event.plan`, ...).

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::model::AutomationGraph;
use crate::js;

pub const CONDITION_OPERATORS: [&str; 12] = [
	"eq",
	"neq",
	"gt",
	"gte",
	"lt",
	"lte",
	"contains",
	"starts_with",
	"ends_with",
	"exists",
	"not_exists",
	"is_empty",
];

/// Operators that only look at the field, never at `value`.
const VALUELESS: [&str; 3] = ["exists", "not_exists", "is_empty"];

/// Groups nest at most this deep.
pub const MAX_DEPTH: usize = 4;

/// A rule or a group, serialized as the TS `ConditionConfig`
/// (`{type: "rule", field, operator, value}` / `{type, rules}`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ConditionConfig {
	Rule(ConditionRule),
	And { rules: Vec<ConditionConfig> },
	Or { rules: Vec<ConditionConfig> },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConditionRule {
	pub field: String,
	pub operator: String,
	/// A string, number, boolean or null, or `{"var": "<field>"}`; `""` for
	/// the valueless operators.
	pub value: Value,
}

/// Run variables: a missing key is `undefined` / `null` in the TS.
pub type Vars = HashMap<String, String>;

/// `{var: "<field>"}` with a string `var`.
fn var_ref(value: &Value) -> Option<&str> {
	value.as_object()?.get("var")?.as_str()
}

fn parse_value(raw: Option<&Value>) -> Result<Option<Value>, String> {
	match raw {
		None => Ok(None),
		Some(v @ (Value::Null | Value::String(_) | Value::Number(_) | Value::Bool(_))) => {
			Ok(Some(v.clone()))
		}
		Some(v) => match var_ref(v) {
			Some(reference) => {
				let reference = js::js_trim(reference);
				if reference.is_empty() {
					return Err("Condition value { var } needs a field name.".into());
				}
				Ok(Some(json!({ "var": reference })))
			}
			None => Err(
				"Condition value must be a string, number, boolean, null or { \"var\": \"<field>\" }."
					.into(),
			),
		},
	}
}

fn parse_config(data: &Map<String, Value>, depth: usize) -> Result<ConditionConfig, String> {
	// `data.type ?? "rule"`.
	let kind = match data.get("type") {
		None | Some(Value::Null) => Value::from("rule"),
		Some(other) => other.clone(),
	};
	if let Some(group @ ("and" | "or")) = kind.as_str() {
		if depth >= MAX_DEPTH {
			return Err(format!(
				"Condition groups can nest at most {MAX_DEPTH} levels."
			));
		}
		let rules = match data.get("rules") {
			Some(Value::Array(rules)) if !rules.is_empty() => rules,
			_ => return Err(format!("An \"{group}\" condition needs at least one rule.")),
		};
		let rules = rules
			.iter()
			.map(|rule| match rule {
				Value::Object(rule) => parse_config(rule, depth + 1),
				_ => Err("Each condition rule must be an object.".to_string()),
			})
			.collect::<Result<Vec<_>, _>>()?;
		return Ok(if group == "and" {
			ConditionConfig::And { rules }
		} else {
			ConditionConfig::Or { rules }
		});
	}
	if kind.as_str() != Some("rule") {
		return Err("Condition type must be \"rule\", \"and\" or \"or\".".into());
	}

	let field = js::string_or_empty(data.get("field"));
	let field = js::js_trim(&field);
	if field.is_empty() {
		return Err("Condition needs a field to check.".into());
	}
	let operator = js::string_or_empty(data.get("operator"));
	let operator = js::js_trim(&operator);
	if !CONDITION_OPERATORS.contains(&operator) {
		return Err("Condition operator is invalid.".into());
	}
	let value = parse_value(data.get("value"))?;
	let valueless = VALUELESS.contains(&operator);
	let missing = match &value {
		None | Some(Value::Null) => true,
		Some(Value::String(s)) => js::js_trim(s).is_empty(),
		_ => false,
	};
	if !valueless && missing {
		return Err("Condition needs a value to compare.".into());
	}
	Ok(ConditionConfig::Rule(ConditionRule {
		field: field.to_string(),
		operator: operator.to_string(),
		value: if valueless {
			Value::from("")
		} else {
			value.unwrap_or(Value::Null)
		},
	}))
}

/// Reads a condition step's config: a single `rule` (also the older flat
/// `{field, operator, value}` the dashboard stores) or an `and`/`or` group.
pub fn parse_condition_data(data: &Map<String, Value>) -> Result<ConditionConfig, String> {
	parse_config(data, 0)
}

/// The target of `node_id`'s Yes or No path (handle or `data.branch`).
pub fn get_branch_target<'g>(
	graph: &'g AutomationGraph,
	node_id: &str,
	branch: &str,
) -> Option<&'g str> {
	graph
		.edges
		.iter()
		.find(|edge| {
			edge.source == node_id
				&& (edge.source_handle() == Some(branch) || edge.data_branch() == Some(branch))
		})
		.map(|edge| edge.target.as_str())
}

/// Evaluates a condition against a flat vars map. Field paths are looked up
/// as written. A `{var}` value that points at missing data never matches.
pub fn evaluate_condition(condition: &ConditionConfig, vars: &Vars) -> bool {
	match condition {
		ConditionConfig::And { rules } => rules.iter().all(|rule| evaluate_condition(rule, vars)),
		ConditionConfig::Or { rules } => rules.iter().any(|rule| evaluate_condition(rule, vars)),
		ConditionConfig::Rule(rule) => evaluate_rule(rule, vars),
	}
}

fn normalize(value: &str) -> String {
	js::js_trim(value).to_lowercase()
}

fn has_text(value: Option<&String>) -> bool {
	value.is_some_and(|v| !js::js_trim(v).is_empty())
}

pub fn evaluate_rule(rule: &ConditionRule, vars: &Vars) -> bool {
	let actual = vars.get(&rule.field);
	let has_value = has_text(actual);
	let actual = if has_value {
		actual.map_or("", String::as_str)
	} else {
		""
	};

	match rule.operator.as_str() {
		"exists" => return has_value,
		"not_exists" | "is_empty" => return !has_value,
		_ => {}
	}

	let expected = match var_ref(&rule.value) {
		Some(reference) => {
			let target = vars.get(reference);
			if !has_text(target) {
				return false;
			}
			target.cloned().unwrap_or_default()
		}
		None => match &rule.value {
			Value::Null => String::new(),
			other => js::string(other),
		},
	};

	match rule.operator.as_str() {
		"eq" => normalize(actual) == normalize(&expected),
		"neq" => normalize(actual) != normalize(&expected),
		"contains" => normalize(actual).contains(&normalize(&expected)),
		"starts_with" => normalize(actual).starts_with(&normalize(&expected)),
		"ends_with" => normalize(actual).ends_with(&normalize(&expected)),
		"gt" => has_value && compare_numbers(actual, &expected) > 0,
		"gte" => {
			has_value && compare_numbers(actual, &expected) >= 0 && is_numeric(actual, &expected)
		}
		"lt" => has_value && compare_numbers(actual, &expected) < 0,
		"lte" => {
			has_value && compare_numbers(actual, &expected) <= 0 && is_numeric(actual, &expected)
		}
		_ => false,
	}
}

fn is_numeric(left: &str, right: &str) -> bool {
	js::string_to_number(left).is_finite() && js::string_to_number(right).is_finite()
}

fn compare_numbers(left: &str, right: &str) -> i8 {
	let a = js::string_to_number(left);
	let b = js::string_to_number(right);
	if !a.is_finite() || !b.is_finite() {
		return 0;
	}
	if a > b {
		1
	} else if a < b {
		-1
	} else {
		0
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::graph::model::GraphEdge;

	fn parse(value: Value) -> Result<ConditionConfig, String> {
		parse_condition_data(value.as_object().unwrap())
	}

	fn rule(field: &str, operator: &str, value: Value) -> ConditionConfig {
		ConditionConfig::Rule(ConditionRule {
			field: field.into(),
			operator: operator.into(),
			value,
		})
	}

	fn vars(pairs: &[(&str, &str)]) -> Vars {
		pairs
			.iter()
			.map(|(k, v)| (k.to_string(), v.to_string()))
			.collect()
	}

	#[test]
	fn requires_field_operator_and_value() {
		assert!(parse(json!({})).unwrap_err().contains("field"));
		assert!(
			parse(json!({"field": "status"}))
				.unwrap_err()
				.contains("operator")
		);
		assert!(
			parse(json!({"field": "status", "operator": "eq"}))
				.unwrap_err()
				.contains("value")
		);
	}

	#[test]
	fn allows_empty_value_for_exists() {
		let parsed = parse(json!({"field": "firstName", "operator": "exists"})).unwrap();
		assert_eq!(
			serde_json::to_value(&parsed).unwrap(),
			json!({"type": "rule", "field": "firstName", "operator": "exists", "value": ""})
		);
	}

	fn base_vars() -> Vars {
		vars(&[
			("status", "subscribed"),
			("firstName", "Ada"),
			("event.plan", "pro"),
			("property.seats", "10"),
		])
	}

	#[test]
	fn equals_is_case_insensitive() {
		let v = base_vars();
		assert!(evaluate_condition(
			&rule("event.plan", "eq", json!("PRO")),
			&v
		));
		assert!(!evaluate_condition(
			&rule("event.plan", "eq", json!("free")),
			&v
		));
	}

	#[test]
	fn exists_and_not_exists() {
		let v = base_vars();
		assert!(evaluate_condition(
			&rule("firstName", "exists", json!("")),
			&v
		));
		assert!(evaluate_condition(
			&rule("lastName", "not_exists", json!("")),
			&v
		));
	}

	#[test]
	fn numeric_greater_and_less_than() {
		let v = base_vars();
		assert!(evaluate_condition(
			&rule("property.seats", "gt", json!("5")),
			&v
		));
		assert!(!evaluate_condition(
			&rule("property.seats", "lt", json!("5")),
			&v
		));
	}

	#[test]
	fn resolves_yes_and_no_from_handle_or_edge_data() {
		let mut yes = GraphEdge::new("e-yes", "cond", "send-yes");
		yes.source_handle = Some(Some("yes".into()));
		let mut no = GraphEdge::new("e-no", "cond", "send-no");
		no.data = Some(json!({"branch": "no"}).as_object().unwrap().clone());
		let graph = AutomationGraph {
			nodes: vec![],
			edges: vec![yes, no],
		};
		assert_eq!(get_branch_target(&graph, "cond", "yes"), Some("send-yes"));
		assert_eq!(get_branch_target(&graph, "cond", "no"), Some("send-no"));
	}

	fn group_vars() -> Vars {
		vars(&[
			("event.plan", "pro"),
			("event.amount", "120"),
			("event.order_id", "ord_1"),
			("wait.order_id", "ord_1"),
			("contact.email", "ada@example.com"),
		])
	}

	#[test]
	fn parses_and_or_groups_with_nested_rules() {
		let parsed = parse(json!({
			"type": "and",
			"rules": [
				{"type": "rule", "field": "event.plan", "operator": "eq", "value": "pro"},
				{"type": "rule", "field": "event.amount", "operator": "gte", "value": 100}
			]
		}))
		.unwrap();
		assert_eq!(
			serde_json::to_value(&parsed).unwrap(),
			json!({
				"type": "and",
				"rules": [
					{"type": "rule", "field": "event.plan", "operator": "eq", "value": "pro"},
					{"type": "rule", "field": "event.amount", "operator": "gte", "value": 100}
				]
			})
		);
		assert!(
			parse(json!({"type": "or", "rules": []}))
				.unwrap_err()
				.contains("at least one rule")
		);
	}

	#[test]
	fn and_needs_every_rule_or_needs_one() {
		let v = group_vars();
		let pro = rule("event.plan", "eq", json!("pro"));
		let big = rule("event.amount", "gte", json!(500));
		assert!(!evaluate_condition(
			&ConditionConfig::And {
				rules: vec![pro.clone(), big.clone()]
			},
			&v
		));
		assert!(evaluate_condition(
			&ConditionConfig::Or {
				rules: vec![pro, big]
			},
			&v
		));
	}

	#[test]
	fn gte_lte_starts_ends_and_is_empty() {
		let v = group_vars();
		let amount = |operator: &str, value: Value| {
			parse(json!({"field": "event.amount", "operator": operator, "value": value})).unwrap()
		};
		assert!(evaluate_condition(&amount("gte", json!(120)), &v));
		assert!(!evaluate_condition(&amount("lte", json!(119)), &v));
		let ends = parse(
			json!({"field": "contact.email", "operator": "ends_with", "value": "@EXAMPLE.com"}),
		)
		.unwrap();
		assert!(evaluate_condition(&ends, &v));
		let starts =
			parse(json!({"field": "contact.email", "operator": "starts_with", "value": "bob"}))
				.unwrap();
		assert!(!evaluate_condition(&starts, &v));
		let empty = parse(json!({"field": "event.coupon", "operator": "is_empty"})).unwrap();
		assert!(evaluate_condition(&empty, &v));
	}

	#[test]
	fn var_compares_against_another_field_and_missing_data_never_matches() {
		let v = group_vars();
		let same = parse(
			json!({"field": "wait.order_id", "operator": "eq", "value": {"var": "event.order_id"}}),
		)
		.unwrap();
		assert!(evaluate_condition(&same, &v));
		let missing = parse(
			json!({"field": "wait.order_id", "operator": "neq", "value": {"var": "event.missing"}}),
		)
		.unwrap();
		assert!(!evaluate_condition(&missing, &v));
	}

	#[test]
	fn nesting_is_capped() {
		let mut config = json!({"field": "a", "operator": "exists"});
		for _ in 0..5 {
			config = json!({"type": "and", "rules": [config]});
		}
		assert!(parse(config).unwrap_err().contains("at most 4 levels"));
		assert!(
			parse(json!({"field": "a", "operator": "eq", "value": [1]}))
				.unwrap_err()
				.contains("must be a string")
		);
	}
}
