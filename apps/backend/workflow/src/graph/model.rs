//! The stored automation graph (`AutomationGraph` in `@reloop/db/schema`):
//! the dashboard's React Flow canvas, nodes plus edges, kept as JSONB on
//! `automation.graph` and `automation_version.graph`.
//!
//! Fields not in the schema are dropped on the way in, as Elysia's
//! normalization did. Positions are kept as JSON numbers so `0` stays `0`
//! (not `0.0`). Arrays keep their order: the engine takes "the first edge"
//! out of a step, so edge order is behavior.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Number, Value};
use utoipa::ToSchema;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AutomationGraph {
	pub nodes: Vec<GraphNode>,
	pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Position {
	#[schema(value_type = f64)]
	pub x: Number,
	#[schema(value_type = f64)]
	pub y: Number,
}

impl Position {
	pub fn new(x: i64, y: i64) -> Self {
		Self {
			x: Number::from(x),
			y: Number::from(y),
		}
	}
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct GraphNode {
	pub id: String,
	#[serde(rename = "type")]
	pub node_type: String,
	pub position: Position,
	/// Step settings; free-form (see `steps.rs` for what each type reads).
	#[serde(default)]
	#[schema(value_type = Object)]
	pub data: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
	pub id: String,
	pub source: String,
	pub target: String,
	/// Absent, `null` or a handle name (`yes` / `no` on a condition).
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	#[schema(value_type = Option<String>, nullable = true)]
	pub source_handle: Option<Option<String>>,
	#[serde(
		default,
		deserialize_with = "present",
		skip_serializing_if = "Option::is_none"
	)]
	#[schema(value_type = Option<String>, nullable = true)]
	pub target_handle: Option<Option<String>>,
	#[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
	pub edge_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<Object>)]
	pub data: Option<Map<String, Value>>,
}

/// A field that is present (even as `null`) is `Some`; absent is `None`
/// through `#[serde(default)]`.
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
	D: Deserializer<'de>,
	T: Deserialize<'de>,
{
	Option::<T>::deserialize(deserializer).map(Some)
}

impl GraphEdge {
	/// A plain edge `source → target` (tests, fixtures).
	#[cfg(test)]
	pub fn new(id: &str, source: &str, target: &str) -> Self {
		Self {
			id: id.into(),
			source: source.into(),
			target: target.into(),
			source_handle: None,
			target_handle: None,
			edge_type: None,
			data: None,
		}
	}

	/// `edge.sourceHandle` when it is a string.
	pub fn source_handle(&self) -> Option<&str> {
		self.source_handle.as_ref().and_then(Option::as_deref)
	}

	/// `edge.data?.branch` when it is a string.
	pub fn data_branch(&self) -> Option<&str> {
		self.data
			.as_ref()
			.and_then(|data| data.get("branch"))
			.and_then(Value::as_str)
	}
}

impl GraphNode {
	/// A node at the origin (tests, fixtures).
	#[cfg(test)]
	pub fn new(id: &str, node_type: &str, data: Value) -> Self {
		Self {
			id: id.into(),
			node_type: node_type.into(),
			position: Position::new(0, 0),
			data: match data {
				Value::Object(map) => map,
				_ => Map::new(),
			},
		}
	}

	pub fn is(&self, node_type: &str) -> bool {
		self.node_type == node_type
	}
}

impl AutomationGraph {
	/// Reads a stored graph. Anything that isn't a graph (never written by
	/// either service) reads as an empty one, like TS `graph ?? {nodes: [],
	/// edges: []}`, instead of failing the request.
	pub fn from_stored(value: &Value) -> Self {
		match serde_json::from_value(value.clone()) {
			Ok(graph) => graph,
			Err(error) => {
				tracing::warn!(error = %error, "Stored automation graph is malformed; reading it as empty");
				Self::default()
			}
		}
	}

	pub fn to_value(&self) -> Value {
		serde_json::to_value(self).unwrap_or(Value::Null)
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn keeps_null_handles_and_integer_positions() {
		let raw = json!({
			"nodes": [{"id": "trigger", "type": "trigger", "position": {"x": 220, "y": 60.5}, "data": {}, "extra": 1}],
			"edges": [
				{"id": "e1", "source": "a", "target": "b", "sourceHandle": null},
				{"id": "e2", "source": "a", "target": "c", "sourceHandle": "yes", "data": {"branch": "yes"}}
			]
		});
		let graph: AutomationGraph = serde_json::from_value(raw).unwrap();
		let back = graph.to_value();
		assert_eq!(back["nodes"][0]["position"], json!({"x": 220, "y": 60.5}));
		assert!(back["nodes"][0].get("extra").is_none());
		assert_eq!(back["edges"][0]["sourceHandle"], Value::Null);
		assert!(back["edges"][0].get("targetHandle").is_none());
		assert_eq!(graph.edges[1].source_handle(), Some("yes"));
		assert_eq!(graph.edges[1].data_branch(), Some("yes"));
	}

	#[test]
	fn malformed_stored_graphs_read_as_empty() {
		assert_eq!(
			AutomationGraph::from_stored(&json!({"nodes": 1})),
			AutomationGraph::default()
		);
	}
}
