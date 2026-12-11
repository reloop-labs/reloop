//! Automation graphs (`lib/automation/graph.ts`): reading the stored canvas,
//! the shape rules every stored graph follows, and what activation requires.
//!
//! - [`model`]: the stored JSON types.
//! - [`condition`]: condition steps (parse, evaluate, Yes/No targets).
//! - [`steps`]: the public `steps` + `connections` API shape ⇄ the graph.

pub mod condition;
pub mod model;
pub mod steps;

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

pub use self::model::{AutomationGraph, GraphEdge, GraphNode, Position};
use crate::js;

pub const TRIGGER_NODE_ID: &str = "trigger";

/// Longest single delay. Without a cap a huge amount overflows the
/// timestamp and the step-run insert fails after the enrollment committed.
pub const MAX_DELAY_MS: i64 = 365 * 86_400_000;

/// Graph size caps: activation and the enrollment view do work per node.
pub const MAX_GRAPH_NODES: usize = 100;
pub const MAX_GRAPH_EDGES: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelayUnit {
	Minutes,
	Hours,
	Days,
}

impl DelayUnit {
	pub fn parse(value: &str) -> Option<Self> {
		match value {
			"minutes" => Some(Self::Minutes),
			"hours" => Some(Self::Hours),
			"days" => Some(Self::Days),
			_ => None,
		}
	}

	pub fn as_str(self) -> &'static str {
		match self {
			Self::Minutes => "minutes",
			Self::Hours => "hours",
			Self::Days => "days",
		}
	}

	fn millis(self) -> f64 {
		match self {
			Self::Days => 86_400_000.0,
			Self::Hours => 3_600_000.0,
			Self::Minutes => 60_000.0,
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelayNodeData {
	pub amount: f64,
	pub unit: DelayUnit,
}

/// An empty draft: just the trigger.
pub fn empty_graph() -> AutomationGraph {
	AutomationGraph {
		nodes: vec![GraphNode {
			id: TRIGGER_NODE_ID.into(),
			node_type: "trigger".into(),
			position: Position::new(220, 60),
			data: Map::new(),
		}],
		edges: Vec::new(),
	}
}

fn non_empty_str<'a>(data: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
	data.get(key)
		.and_then(Value::as_str)
		.filter(|s| !s.is_empty())
}

/// The custom event key from the trigger node: `eventKey`, falling back to
/// `eventId` for older drafts.
pub fn extract_trigger_event(graph: &AutomationGraph) -> Option<&str> {
	let trigger = find_trigger_node(graph)?;
	non_empty_str(&trigger.data, "eventKey").or_else(|| non_empty_str(&trigger.data, "eventId"))
}

/// Targets of `node_id`'s edges, in edge order.
pub fn get_outgoing_targets<'g>(graph: &'g AutomationGraph, node_id: &str) -> Vec<&'g str> {
	graph
		.edges
		.iter()
		.filter(|edge| edge.source == node_id)
		.map(|edge| edge.target.as_str())
		.collect()
}

pub fn find_node<'g>(graph: &'g AutomationGraph, node_id: &str) -> Option<&'g GraphNode> {
	graph.nodes.iter().find(|node| node.id == node_id)
}

pub fn find_trigger_node(graph: &AutomationGraph) -> Option<&GraphNode> {
	graph
		.nodes
		.iter()
		.find(|node| node.id == TRIGGER_NODE_ID || node.is("trigger"))
}

/// First action node(s) after the trigger; runs take the first.
pub fn get_first_action_node_ids(graph: &AutomationGraph) -> Vec<&str> {
	match find_trigger_node(graph) {
		Some(trigger) => get_outgoing_targets(graph, &trigger.id),
		None => Vec::new(),
	}
}

/// A delay step's settings, capped at [`MAX_DELAY_MS`].
pub fn parse_delay_data(data: &Map<String, Value>) -> Result<DelayNodeData, String> {
	let amount = js::number(data.get("amount"));
	if !amount.is_finite() || amount < 0.0 {
		return Err("Delay amount must be a non-negative number".into());
	}
	let Some(unit) = data
		.get("unit")
		.and_then(Value::as_str)
		.and_then(DelayUnit::parse)
	else {
		return Err("Delay unit must be minutes, hours, or days".into());
	};
	let delay = DelayNodeData { amount, unit };
	if delay_to_ms_f64(delay) > MAX_DELAY_MS as f64 {
		return Err("Delay can be at most 365 days".into());
	}
	Ok(delay)
}

fn delay_to_ms_f64(data: DelayNodeData) -> f64 {
	(data.amount * data.unit.millis()).floor().max(0.0)
}

/// Milliseconds of a parsed delay (never more than [`MAX_DELAY_MS`] for a
/// value from [`parse_delay_data`]).
pub fn delay_to_ms(data: DelayNodeData) -> i64 {
	delay_to_ms_f64(data).min(i64::MAX as f64) as i64
}

/// True when following edges can return to a node already on the path.
/// Iterative, so a long chain can't overflow the stack.
pub fn has_cycle(edges: &[GraphEdge]) -> bool {
	let mut order: Vec<&str> = Vec::new();
	let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
	for edge in edges {
		next.entry(edge.source.as_str())
			.or_insert_with(|| {
				order.push(edge.source.as_str());
				Vec::new()
			})
			.push(edge.target.as_str());
	}
	#[derive(Clone, Copy, PartialEq)]
	enum Mark {
		Visiting,
		Done,
	}
	let mut state: HashMap<&str, Mark> = HashMap::new();
	let empty: Vec<&str> = Vec::new();
	for start in order {
		if state.contains_key(start) {
			continue;
		}
		let mut stack: Vec<(&str, usize)> = vec![(start, 0)];
		state.insert(start, Mark::Visiting);
		while let Some(top) = stack.last_mut() {
			let targets = next.get(top.0).unwrap_or(&empty);
			if top.1 >= targets.len() {
				state.insert(top.0, Mark::Done);
				stack.pop();
				continue;
			}
			let target = targets[top.1];
			top.1 += 1;
			match state.get(target) {
				Some(Mark::Visiting) => return true,
				Some(Mark::Done) => continue,
				None => {
					state.insert(target, Mark::Visiting);
					stack.push((target, 0));
				}
			}
		}
	}
	false
}

/// The handle or `data.branch` of an edge leaving a condition.
fn branch_of(edge: &GraphEdge) -> Option<&str> {
	// `edge.sourceHandle ?? edge.data?.branch`: a null handle falls through.
	match &edge.source_handle {
		Some(Some(handle)) => Some(handle.as_str()),
		_ => edge.data_branch(),
	}
}

/// Shape rules every stored graph must follow, draft or not. The engine
/// walks edges until it runs out of them, so a loop (`send → delay(0) →
/// send`) would email a contact forever. Dashboard drafts are always trees,
/// so these never reject anything the editor can draw.
pub fn graph_structure_problems(graph: &AutomationGraph) -> Vec<String> {
	let mut errors = Vec::new();
	if graph.nodes.len() > MAX_GRAPH_NODES {
		errors.push(format!(
			"A workflow can have at most {MAX_GRAPH_NODES} steps."
		));
	}
	if graph.edges.len() > MAX_GRAPH_EDGES {
		errors.push(format!(
			"A workflow can have at most {MAX_GRAPH_EDGES} connections."
		));
	}
	if !errors.is_empty() {
		return errors;
	}

	let mut by_id: HashMap<&str, &GraphNode> = HashMap::new();
	for node in &graph.nodes {
		if by_id.contains_key(node.id.as_str()) {
			errors.push(format!("Step id \"{}\" is used more than once.", node.id));
		}
		by_id.insert(&node.id, node);
	}

	let mut incoming: HashSet<&str> = HashSet::new();
	let mut exits: HashSet<(&str, &str)> = HashSet::new();
	for edge in &graph.edges {
		let (Some(source), Some(target)) = (
			by_id.get(edge.source.as_str()),
			by_id.get(edge.target.as_str()),
		) else {
			errors.push(format!(
				"Connection \"{}\" → \"{}\" points to a step that doesn't exist.",
				edge.source, edge.target
			));
			continue;
		};
		if edge.source == edge.target {
			errors.push(format!("Step \"{}\" can't connect to itself.", edge.source));
			continue;
		}
		if target.is("trigger") {
			errors.push("Nothing can connect into the trigger.".into());
			continue;
		}
		if incoming.contains(edge.target.as_str()) {
			errors.push(format!(
				"Step \"{}\" has more than one incoming connection.",
				edge.target
			));
		}
		incoming.insert(&edge.target);

		let branch = if source.is("condition") {
			let branch = branch_of(edge);
			if !matches!(branch, Some("yes" | "no")) {
				errors.push(format!(
					"Connections from condition \"{}\" must be its Yes or No path.",
					edge.source
				));
				continue;
			}
			branch
		} else {
			None
		};
		let exit = (edge.source.as_str(), branch.unwrap_or(""));
		if exits.contains(&exit) {
			errors.push(match branch {
				Some(branch) => format!(
					"Condition \"{}\" has more than one {} path.",
					edge.source,
					if branch == "yes" { "Yes" } else { "No" }
				),
				None => format!("Step \"{}\" has more than one next step.", edge.source),
			});
		}
		exits.insert(exit);
	}

	if has_cycle(&graph.edges) {
		errors.push("Connections can't loop back to an earlier step.".into());
	}
	errors
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphValidation {
	pub errors: Vec<String>,
	pub trigger_event: Option<String>,
}

impl GraphValidation {
	pub fn is_valid(&self) -> bool {
		self.errors.is_empty()
	}
}

/// What activation requires on top of [`graph_structure_problems`]: a
/// trigger with a custom event, at least one step, every step reachable, and
/// complete delay / send / condition settings.
pub fn validate_automation_graph(graph: &AutomationGraph) -> GraphValidation {
	let mut errors = graph_structure_problems(graph);
	// Unusable shape (or too big to walk cheaply): stop before the per-node checks.
	if !errors.is_empty() {
		return GraphValidation {
			errors,
			trigger_event: None,
		};
	}
	let Some(trigger) = find_trigger_node(graph) else {
		errors.push("Workflow must include a trigger node.".into());
		return GraphValidation {
			errors,
			trigger_event: None,
		};
	};

	// Custom event key (org-defined), not a platform webhook-events id.
	let event_id = non_empty_str(&trigger.data, "eventKey")
		.or_else(|| trigger.data.get("eventId").and_then(Value::as_str))
		.unwrap_or("")
		.to_string();
	if event_id.is_empty() {
		errors.push("Select a custom event trigger.".into());
	}

	let is_action =
		|node: &&GraphNode| node.is("delay") || node.is("send_email") || node.is("condition");
	if !graph.nodes.iter().any(|n| is_action(&n)) {
		errors.push("Add at least one Delay, Condition, or Send email step.".into());
	}

	let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
	for edge in &graph.edges {
		adjacency
			.entry(edge.source.as_str())
			.or_default()
			.push(edge.target.as_str());
	}
	let mut reachable: HashSet<&str> = HashSet::new();
	let mut stack = vec![trigger.id.as_str()];
	while let Some(id) = stack.pop() {
		if !reachable.insert(id) {
			continue;
		}
		for next in adjacency.get(id).into_iter().flatten() {
			if !reachable.contains(next) {
				stack.push(next);
			}
		}
	}
	if graph
		.nodes
		.iter()
		.filter(is_action)
		.any(|n| !reachable.contains(n.id.as_str()))
	{
		errors.push("Connect the trigger to every step.".into());
	}

	for node in &graph.nodes {
		match node.node_type.as_str() {
			"delay" => {
				if let Err(e) = parse_delay_data(&node.data) {
					errors.push(format!("Delay step \"{}\": {e}", node.id));
				}
			}
			"send_email" => {
				let template_id = js::trimmed_str(node.data.get("templateId")).unwrap_or("");
				if !template_id.is_empty() {
					continue;
				}
				let field = |key: &str| js::string_or_empty(node.data.get(key));
				if js::js_trim(&field("to")).is_empty() {
					errors.push(format!(
						"Send email step \"{}\" needs a To address.",
						node.id
					));
				}
				if js::js_trim(&field("from")).is_empty() {
					errors.push(format!(
						"Send email step \"{}\" needs a From address.",
						node.id
					));
				}
				if js::js_trim(&field("subject")).is_empty() {
					errors.push(format!("Send email step \"{}\" needs a Subject.", node.id));
				}
			}
			"condition" => {
				if let Err(e) = condition::parse_condition_data(&node.data) {
					errors.push(format!("Condition step \"{}\": {e}", node.id));
				}
				let has = |branch: &str| {
					graph.edges.iter().any(|e| {
						e.source == node.id
							&& (e.source_handle() == Some(branch)
								|| e.data_branch() == Some(branch))
					})
				};
				if !has("yes") && !has("no") {
					errors.push(format!(
						"Condition step \"{}\" needs a Yes or No path connected.",
						node.id
					));
				}
			}
			_ => {}
		}
	}

	GraphValidation {
		errors,
		trigger_event: (!event_id.is_empty()).then_some(event_id),
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn graph(nodes: Vec<GraphNode>, edges: Vec<GraphEdge>) -> AutomationGraph {
		AutomationGraph { nodes, edges }
	}

	fn trigger() -> GraphNode {
		GraphNode::new("trigger", "trigger", json!({"eventKey": "user.signed_up"}))
	}

	fn send() -> GraphNode {
		GraphNode::new(
			"send-1",
			"send_email",
			json!({"to": "{{contact.email}}", "from": "hello@example.com", "subject": "Welcome"}),
		)
	}

	fn edge(id: &str, source: &str, target: &str) -> GraphEdge {
		GraphEdge::new(id, source, target)
	}

	fn delay(id: &str, amount: i64) -> GraphNode {
		GraphNode::new(id, "delay", json!({"amount": amount, "unit": "minutes"}))
	}

	#[test]
	fn accepts_a_linear_signup_drip() {
		let result = validate_automation_graph(&graph(
			vec![trigger(), send()],
			vec![edge("e1", "trigger", "send-1")],
		));
		assert!(result.is_valid(), "{:?}", result.errors);
		assert_eq!(result.trigger_event.as_deref(), Some("user.signed_up"));
	}

	#[test]
	fn requires_a_custom_event_on_the_trigger() {
		let mut t = trigger();
		t.data = Map::new();
		let result = validate_automation_graph(&graph(
			vec![t, send()],
			vec![edge("e1", "trigger", "send-1")],
		));
		assert!(!result.is_valid());
		assert!(result.errors.iter().any(|e| e.contains("custom event")));
	}

	#[test]
	fn requires_from_on_send_email_steps() {
		let mut s = send();
		s.data = json!({"to": "{{contact.email}}", "subject": "Welcome"})
			.as_object()
			.unwrap()
			.clone();
		let result = validate_automation_graph(&graph(
			vec![trigger(), s],
			vec![edge("e1", "trigger", "send-1")],
		));
		assert!(!result.is_valid());
		assert!(result.errors.iter().any(|e| e.contains("From")));
	}

	#[test]
	fn accepts_a_template_only_send_email_step() {
		let mut s = send();
		s.data = json!({"templateId": "tmpl_123"})
			.as_object()
			.unwrap()
			.clone();
		let result = validate_automation_graph(&graph(
			vec![trigger(), s],
			vec![edge("e1", "trigger", "send-1")],
		));
		assert!(result.is_valid(), "{:?}", result.errors);
	}

	#[test]
	fn first_action_follows_the_trigger_even_if_its_id_is_not_trigger() {
		let mut t = trigger();
		t.id = "start".into();
		let g = graph(vec![t, send()], vec![edge("e1", "start", "send-1")]);
		assert_eq!(get_first_action_node_ids(&g), vec!["send-1"]);
	}

	fn condition_node(data: Value) -> GraphNode {
		GraphNode::new("cond", "condition", data)
	}

	#[test]
	fn accepts_a_condition_with_a_yes_path() {
		let mut yes = edge("e1", "cond", "send-1");
		yes.source_handle = Some(Some("yes".into()));
		let result = validate_automation_graph(&graph(
			vec![
				trigger(),
				condition_node(json!({"field": "event.plan", "operator": "eq", "value": "pro"})),
				send(),
			],
			vec![edge("e0", "trigger", "cond"), yes],
		));
		assert!(result.is_valid(), "{:?}", result.errors);
	}

	#[test]
	fn rejects_a_condition_with_no_branches() {
		let result = validate_automation_graph(&graph(
			vec![
				trigger(),
				condition_node(json!({"field": "status", "operator": "eq", "value": "subscribed"})),
			],
			vec![edge("e0", "trigger", "cond")],
		));
		assert!(!result.is_valid());
		assert!(result.errors.iter().any(|e| e.contains("Yes or No")));
	}

	#[test]
	fn extract_trigger_event_prefers_event_key() {
		let t = GraphNode::new(
			"trigger",
			"trigger",
			json!({"eventKey": "user.signed_up", "eventId": "evt_old"}),
		);
		assert_eq!(
			extract_trigger_event(&graph(vec![t], vec![])),
			Some("user.signed_up")
		);
	}

	#[test]
	fn rejects_a_send_delay_send_loop() {
		let result = validate_automation_graph(&graph(
			vec![trigger(), send(), delay("wait", 0)],
			vec![
				edge("e1", "trigger", "send-1"),
				edge("e2", "send-1", "wait"),
				edge("e3", "wait", "send-1"),
			],
		));
		assert!(!result.is_valid());
		assert!(result.errors.join(" ").contains("loop back"));
	}

	#[test]
	fn rejects_self_loops_fan_in_fan_out_and_dangling_edges() {
		let problems = graph_structure_problems(&graph(
			vec![trigger(), send(), delay("a", 0), delay("b", 0)],
			vec![
				edge("e1", "trigger", "send-1"),
				edge("e2", "send-1", "a"),
				edge("e3", "send-1", "b"),
				edge("e4", "a", "b"),
				edge("e5", "b", "b"),
				edge("e6", "b", "ghost"),
			],
		));
		let text = problems.join(" ");
		assert!(text.contains("more than one next step"), "{text}");
		assert!(text.contains("more than one incoming"), "{text}");
		assert!(text.contains("connect to itself"), "{text}");
		assert!(text.contains("doesn't exist"), "{text}");
	}

	#[test]
	fn rejects_duplicate_ids_trigger_targets_and_unlabelled_condition_exits() {
		let mut both_yes = edge("e3", "cond", "b");
		both_yes.data = Some(json!({"branch": "yes"}).as_object().unwrap().clone());
		let mut yes = edge("e2", "cond", "a");
		yes.source_handle = Some(Some("yes".into()));
		let problems = graph_structure_problems(&graph(
			vec![
				trigger(),
				condition_node(json!({"field": "a", "operator": "exists"})),
				delay("a", 0),
				delay("b", 0),
				delay("b", 0),
				delay("c", 0),
			],
			vec![
				edge("e1", "trigger", "cond"),
				yes,
				both_yes,
				edge("e4", "cond", "c"),
				edge("e5", "a", "trigger"),
			],
		));
		let text = problems.join(" ");
		assert!(
			text.contains("Step id \"b\" is used more than once."),
			"{text}"
		);
		assert!(text.contains("more than one Yes path"), "{text}");
		assert!(text.contains("must be its Yes or No path"), "{text}");
		assert!(
			text.contains("Nothing can connect into the trigger."),
			"{text}"
		);
	}

	#[test]
	fn caps_the_number_of_steps_and_connections() {
		let mut nodes = vec![trigger()];
		nodes.extend((0..MAX_GRAPH_NODES).map(|i| delay(&format!("d{i}"), 0)));
		assert!(
			graph_structure_problems(&graph(nodes, vec![]))
				.join(" ")
				.contains(&format!("at most {MAX_GRAPH_NODES} steps"))
		);
		let edges = (0..=MAX_GRAPH_EDGES)
			.map(|i| edge(&format!("e{i}"), "x", "y"))
			.collect();
		assert!(
			graph_structure_problems(&graph(vec![], edges))
				.join(" ")
				.contains(&format!("at most {MAX_GRAPH_EDGES} connections"))
		);
	}

	#[test]
	fn caps_delays_at_365_days() {
		let data = |amount: Value| {
			json!({"amount": amount, "unit": "days"})
				.as_object()
				.unwrap()
				.clone()
		};
		assert!(parse_delay_data(&data(json!(365))).is_ok());
		assert!(
			parse_delay_data(&data(json!(366)))
				.unwrap_err()
				.contains("at most 365 days")
		);
		assert!(parse_delay_data(&data(json!(1e300))).is_err());
		assert!(parse_delay_data(&data(json!(-1))).is_err());
		assert!(parse_delay_data(&data(json!("abc"))).is_err());
		let ok = parse_delay_data(&data(json!("1.5"))).unwrap();
		assert_eq!(delay_to_ms(ok), 129_600_000);
	}

	#[test]
	fn has_cycle_handles_long_chains_without_recursion() {
		let mut edges: Vec<GraphEdge> = (0..20_000)
			.map(|i| edge(&format!("e{i}"), &format!("n{i}"), &format!("n{}", i + 1)))
			.collect();
		assert!(!has_cycle(&edges));
		edges.push(edge("back", "n20000", "n0"));
		assert!(has_cycle(&edges));
	}
}
