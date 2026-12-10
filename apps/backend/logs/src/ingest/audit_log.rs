//! One structured `activity_log` row, written by the `log.created`
//! subscriber and the onboarding handoff.

use serde_json::Value;
use sqlx::PgPool;

use super::redact::{redact_column, redact_secrets, redact_string};
use crate::js::{now_ms, or_empty_object};

/// Every field of the TS `AuditLogEntry`. `Option` stands for TS
/// `T | null` and for optional (`?`) fields; JSON-typed fields hold the
/// value as sent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AuditLogEntry {
	pub event: String,
	pub level: String,
	pub service: String,
	pub action: String,
	pub actor_type: String,
	pub actor_id: Option<String>,
	pub resource_type: String,
	pub resource_id: Option<String>,
	pub organization_id: Option<String>,
	pub user_id: Option<String>,
	/// `Record<string, unknown>`; `Null` is stored as `{}`.
	pub metadata: Value,
	pub trace_id: Option<String>,
	pub ip_address: Option<String>,
	pub user_agent: Option<String>,
	pub environment: Option<String>,
	/// `{ endpoint?, method?, userAgent?, ipAddress?, statusCode?, requestBody? }`,
	/// stored as sent (unknown keys included).
	pub request_details: Option<Value>,
	pub request_body: Option<Value>,
	pub status_code: Option<i32>,
}

/// `req_<cuid2>`, the id of an entry without a trace id.
pub fn create_request_id() -> String {
	format!("req_{}", cuid2::create_id())
}

/// The columns TS derives from an entry rather than copying them.
#[derive(Debug)]
struct DerivedColumns {
	id: String,
	metadata: Value,
	request_details: Value,
	request_body: Value,
	environment: String,
}

/// Redacts secrets from every free-text column a sender controls (the JSON
/// columns are redacted in [`derive_columns`]).
fn redact_text_columns(entry: &mut AuditLogEntry) {
	for text in [&mut entry.event, &mut entry.service, &mut entry.action] {
		redact_string(text);
	}
	for column in [
		&mut entry.resource_id,
		&mut entry.actor_id,
		&mut entry.user_agent,
		&mut entry.trace_id,
	] {
		redact_column(column);
	}
}

/// Redacts the entry, moves the JSON out of it (`null` stored as `{}`) and
/// picks the row id: the trace id, so a repeated trace id is rejected by the
/// primary key and that row is lost, exactly as in TS.
fn derive_columns(entry: &mut AuditLogEntry, default_environment: &str) -> DerivedColumns {
	redact_text_columns(entry);
	let id = match entry.trace_id.as_deref() {
		Some(trace_id) if !trace_id.is_empty() => trace_id.to_string(),
		_ => create_request_id(),
	};
	let details = entry.request_details.take().unwrap_or(Value::Null);
	// `entry.request_body ?? entry.request_details?.requestBody ?? {}`
	let body = match entry.request_body.take() {
		Some(body) if !body.is_null() => body,
		_ => details.get("requestBody").cloned().unwrap_or(Value::Null),
	};
	DerivedColumns {
		id,
		metadata: redact_secrets(or_empty_object(std::mem::take(&mut entry.metadata))),
		request_details: redact_secrets(or_empty_object(details)),
		request_body: redact_secrets(or_empty_object(body)),
		environment: entry
			.environment
			.take()
			.unwrap_or_else(|| default_environment.to_string()),
	}
}

/// Inserts `entry` into `activity_log`, with secrets redacted from every
/// text and JSON column (`redact.rs`). `default_environment` is used when the entry
/// has none. A failure is logged here (as TS did) and also returned, so
/// callers that care can react.
pub async fn insert(
	db: &PgPool,
	mut entry: AuditLogEntry,
	default_environment: &str,
) -> anyhow::Result<()> {
	let columns = derive_columns(&mut entry, default_environment);
	let result = sqlx::query(
		"INSERT INTO activity_log (
			id, event, level, trace_id, user_id, organization_id, metadata,
			request_details, request_body, status_code, created_at, actor_type,
			actor_id, resource_type, resource_id, service, action, ip_address,
			user_agent, environment
		) VALUES (
			$1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
			$17, $18, $19, $20
		)",
	)
	.bind(&columns.id)
	.bind(&entry.event)
	.bind(&entry.level)
	.bind(&entry.trace_id)
	.bind(&entry.user_id)
	.bind(&entry.organization_id)
	.bind(&columns.metadata)
	.bind(&columns.request_details)
	.bind(&columns.request_body)
	.bind(entry.status_code)
	.bind(now_ms())
	.bind(&entry.actor_type)
	.bind(&entry.actor_id)
	.bind(&entry.resource_type)
	.bind(&entry.resource_id)
	.bind(&entry.service)
	.bind(&entry.action)
	.bind(&entry.ip_address)
	.bind(&entry.user_agent)
	.bind(&columns.environment)
	.execute(db)
	.await;
	if let Err(error) = result {
		tracing::error!(
			error = %error,
			event = %entry.event,
			service = %entry.service,
			"Failed to insert audit log into Postgres"
		);
		return Err(error.into());
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	const KEY: &str = "rl_live_AbCdEfGhIjKlMnOpQrStUvWxYz0";

	#[test]
	fn id_falls_back_to_a_request_id_when_trace_id_is_empty() {
		let id = |trace_id: Option<&str>| {
			let mut entry = AuditLogEntry {
				trace_id: trace_id.map(str::to_string),
				..Default::default()
			};
			derive_columns(&mut entry, "development").id
		};
		assert_eq!(id(Some("trace_1")), "trace_1");
		assert!(id(Some("")).starts_with("req_"));
		assert!(id(None).starts_with("req_"));
	}

	#[test]
	fn redacts_keys_in_every_json_column() {
		let mut entry = AuditLogEntry {
			metadata: json!({ "key": KEY }),
			request_details: Some(json!({
				"endpoint": "/v1/x",
				"extra": KEY,
				"requestBody": { "apiKey": KEY },
			})),
			..Default::default()
		};
		let DerivedColumns {
			metadata,
			request_details: details,
			request_body: body,
			..
		} = derive_columns(&mut entry, "development");
		assert_eq!(metadata, json!({ "key": "[redacted]" }));
		assert_eq!(
			details,
			json!({ "endpoint": "/v1/x", "extra": "[redacted]", "requestBody": { "apiKey": "[redacted]" } })
		);
		// Body falls back to request_details.requestBody.
		assert_eq!(body, json!({ "apiKey": "[redacted]" }));
	}

	#[test]
	fn redacts_keys_in_every_text_column() {
		let mut entry = AuditLogEntry {
			event: format!("e.{KEY}"),
			service: format!("s.{KEY}"),
			action: format!("a.{KEY}"),
			resource_id: Some(format!("r.{KEY}")),
			actor_id: Some(KEY.to_uppercase()),
			user_agent: Some(format!("curl/8 {KEY}")),
			trace_id: Some(format!("trace_{KEY}")),
			..Default::default()
		};
		let columns = derive_columns(&mut entry, "development");
		// The trace id is also the row id: redacted before it is used.
		assert_eq!(columns.id, "trace_[redacted]");
		let stored = format!("{entry:?} {columns:?}");
		assert!(
			!stored.to_lowercase().contains("abcdefghijklmnop"),
			"{stored}"
		);
		assert_eq!(entry.event, "e.[redacted]");
		assert_eq!(entry.user_agent.as_deref(), Some("curl/8 [redacted]"));
	}

	#[test]
	fn missing_json_columns_become_empty_objects() {
		let mut entry = AuditLogEntry {
			metadata: Value::Null,
			environment: Some("test".into()),
			..Default::default()
		};
		let columns = derive_columns(&mut entry, "production");
		assert_eq!(
			(
				columns.metadata,
				columns.request_details,
				columns.request_body
			),
			(json!({}), json!({}), json!({}))
		);
		assert_eq!(columns.environment, "test");
		let mut entry = AuditLogEntry::default();
		assert_eq!(
			derive_columns(&mut entry, "production").environment,
			"production"
		);
	}
}
