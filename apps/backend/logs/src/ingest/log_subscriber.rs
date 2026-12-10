//! `log.created` → one `activity_log` row.
//! Every API request of every service ends up here, so the payload is
//! moved into the row rather than copied.

use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
	IngestContext,
	audit_log::{self, AuditLogEntry},
};

pub const QUEUE: &str = "logs-worker";

/// `LogCreatedPayload` from `packages/bus/src/types.ts`, kept as raw JSON so
/// a field of an unexpected type or shape never drops the whole message.
#[derive(Debug, Clone, Deserialize)]
#[serde(transparent)]
pub struct LogCreatedPayload(pub Value);

/// A payload without `event` or `level`: TS inserted NULL into a NOT NULL
/// column and logged the failure.
#[derive(Debug)]
pub struct IncompletePayload {
	pub event: Option<Value>,
}

/// A JSON scalar as node-postgres wrote it into a text column; see
/// [`crate::js::pg_text`].
fn into_text(value: Option<Value>) -> Option<String> {
	match value? {
		Value::String(s) => Some(s),
		other => crate::js::pg_text(Some(&other)),
	}
}

/// `requestDetails.statusCode` as the integer column stores it: a whole
/// number, or a string of one (`"200"`, which node-postgres let Postgres
/// cast). Anything else (`"OK"`, `200.5`, out of `int4` range) is `None`,
/// and the row is still stored; TS lost the row on the failed cast.
pub fn status_code(value: Option<&Value>) -> Option<i32> {
	match value? {
		Value::Number(number) => number
			.as_i64()
			.or_else(|| {
				number
					.as_f64()
					.filter(|n| n.fract() == 0.0)
					.map(|n| n as i64)
			})
			.and_then(|n| i32::try_from(n).ok()),
		Value::String(text) => text.trim().parse::<i32>().ok(),
		_ => None,
	}
}

/// Moves a non-null field out of the payload. The payload map itself is
/// dropped afterwards, so the order of what is left does not matter.
fn take_field(fields: &mut Map<String, Value>, key: &str) -> Option<Value> {
	fields.remove(key).filter(|v| !v.is_null())
}

impl LogCreatedPayload {
	/// The audit entry for this payload, with the TS subscriber's defaults.
	pub fn into_entry(self) -> Result<AuditLogEntry, IncompletePayload> {
		let Value::Object(mut fields) = self.0 else {
			return Err(IncompletePayload { event: None });
		};
		let mut take = |key: &str| take_field(&mut fields, key);
		let (event, level) = match (take("event"), take("level")) {
			(Some(event), Some(level)) => (event, level),
			(event, _) => return Err(IncompletePayload { event }),
		};
		let details = take("requestDetails");
		let detail = |key: &str| {
			details
				.as_ref()
				.and_then(|d| d.get(key))
				.filter(|v| !v.is_null())
		};
		Ok(AuditLogEntry {
			event: into_text(Some(event)).unwrap_or_default(),
			level: into_text(Some(level)).unwrap_or_default(),
			service: into_text(take("service")).unwrap_or_default(),
			action: into_text(take("action")).unwrap_or_default(),
			actor_type: into_text(take("actor_type")).unwrap_or_else(|| "system".to_string()),
			actor_id: into_text(take("actor_id")),
			resource_type: into_text(take("resource_type")).unwrap_or_default(),
			resource_id: into_text(take("resource_id")),
			organization_id: into_text(take("organization_id")),
			user_id: into_text(take("user_id")),
			trace_id: into_text(take("trace_id")),
			ip_address: into_text(take("ip_address"))
				.or_else(|| crate::js::pg_text(detail("ipAddress"))),
			user_agent: into_text(take("user_agent"))
				.or_else(|| crate::js::pg_text(detail("userAgent"))),
			environment: match take("environment") {
				Some(Value::String(environment)) => Some(environment),
				_ => None,
			},
			metadata: take("metadata").unwrap_or(Value::Null),
			request_body: detail("requestBody").cloned(),
			status_code: status_code(detail("statusCode")),
			request_details: details,
		})
	}
}

pub async fn handle(ctx: &IngestContext, payload: LogCreatedPayload) -> anyhow::Result<()> {
	match payload.into_entry() {
		// `insert` logs its own failure, as insertAuditLog did; TS swallowed it.
		Ok(entry) => {
			let _ = audit_log::insert(&ctx.db, entry, ctx.config.environment()).await;
		}
		Err(IncompletePayload { event }) => tracing::error!(
			event = ?event,
			"Failed to insert audit log: payload has no event or level"
		),
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn maps_payload_like_the_ts_subscriber() {
		let payload = LogCreatedPayload(json!({
			"event": "api_key.created",
			"level": "info",
			"trace_id": "tr_1",
			"metadata": { "name": "Prod" },
			"requestDetails": {
				"endpoint": "/v1/api-keys",
				"method": "POST",
				"userAgent": "curl/8",
				"ipAddress": "10.0.0.1",
				"statusCode": 201,
				"requestBody": { "name": "Prod" },
			},
			"organization_id": "org_1",
			"resource_id": "api_key_1",
			"unknown_field": { "ignored": true },
		}));
		let entry = payload.into_entry().unwrap();
		assert_eq!(entry.event, "api_key.created");
		assert_eq!(entry.level, "info");
		assert_eq!(entry.service, "");
		assert_eq!(entry.action, "");
		assert_eq!(entry.actor_type, "system");
		assert_eq!(entry.resource_type, "");
		assert_eq!(entry.resource_id.as_deref(), Some("api_key_1"));
		assert_eq!(entry.organization_id.as_deref(), Some("org_1"));
		assert_eq!(entry.ip_address.as_deref(), Some("10.0.0.1"));
		assert_eq!(entry.user_agent.as_deref(), Some("curl/8"));
		assert_eq!(entry.status_code, Some(201));
		assert_eq!(entry.request_body, Some(json!({ "name": "Prod" })));
		assert_eq!(entry.environment, None);
	}

	#[test]
	fn status_codes_are_coerced_like_postgres_or_dropped() {
		for (raw, stored) in [
			(json!(200), Some(200)),
			(json!(404.0), Some(404)),
			(json!("200"), Some(200)),
			(json!(" 503 "), Some(503)),
			(json!("OK"), None),
			(json!("200.5"), None),
			(json!(200.5), None),
			(json!(3_000_000_000_i64), None),
			(json!("3000000000"), None),
			(json!(true), None),
			(json!(null), None),
		] {
			let entry = LogCreatedPayload(json!({
				"event": "e", "level": "info", "requestDetails": { "statusCode": raw },
			}))
			.into_entry()
			.unwrap();
			assert_eq!(entry.status_code, stored, "{raw}");
		}
	}

	#[test]
	fn top_level_ip_and_user_agent_win() {
		let payload = LogCreatedPayload(json!({
			"event": "e", "level": "info",
			"ip_address": "1.1.1.1", "user_agent": "ua",
			"requestDetails": { "ipAddress": "2.2.2.2", "userAgent": "other" },
		}));
		let entry = payload.into_entry().unwrap();
		assert_eq!(entry.ip_address.as_deref(), Some("1.1.1.1"));
		assert_eq!(entry.user_agent.as_deref(), Some("ua"));
	}

	#[test]
	fn minimal_or_broken_payloads_do_not_panic() {
		assert!(LogCreatedPayload(json!({})).into_entry().is_err());
		assert!(LogCreatedPayload(json!("nope")).into_entry().is_err());
		let missing_level = LogCreatedPayload(json!({ "event": "e" })).into_entry();
		assert_eq!(missing_level.unwrap_err().event, Some(json!("e")));
		let entry =
			LogCreatedPayload(json!({ "event": "e", "level": "warn", "requestDetails": null }))
				.into_entry()
				.unwrap();
		assert_eq!(entry.request_details, None);
		assert_eq!(entry.status_code, None);
	}
}
