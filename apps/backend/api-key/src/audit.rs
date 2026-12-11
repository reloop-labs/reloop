//! Audit log entries for API key changes. The publisher, the request info
//! extractor and the redaction live in `reloop_service::audit`; this is
//! what api-key audits and what it removes.

use reloop_service::audit::AuditResource;
pub use reloop_service::audit::{AuditEntry, Outcome, RequestInfo, publish};

/// Create and rotate responses carry the plaintext secret in `key`; it is
/// dropped from the metadata, since org members can read the audit log.
pub const RESOURCE: AuditResource = AuditResource {
	resource_type: "api_key",
	label: "API key",
	service: "api-key",
	id_prefix: "api_key_",
	drop_response_fields: &["key"],
	secret_fields: &[],
	header_map_fields: &[],
};

#[cfg(test)]
mod tests {
	use reloop_service::auth::{AuthContext, AuthType};
	use serde_json::json;

	use super::*;

	/// The payload the TS api-key service published for a create, field for
	/// field: the shared publisher must not change it.
	#[test]
	fn create_payload_is_unchanged() {
		let ctx = AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		let request = RequestInfo {
			method: "POST".into(),
			url: "http://localhost/api/api-key/v1".into(),
			user_agent: Some("test-agent".into()),
			ip_address: Some("203.0.113.7".into()),
			content_type: None,
		};
		let body = json!({"name": "k"});
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &RESOURCE,
			action: "created",
			success_status: 201,
			status: 201,
			outcome: Outcome::Success(json!({
				"id": "api_key_abc",
				"key": "rl_prod_SECRETSECRETSECRET",
				"name": "k",
				"start": "rl_prod_AbC",
				"object": "api_key",
			})),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		});
		assert_eq!(
			payload.to_string(),
			json!({
				"event": "api_key.created",
				"level": "info",
				"actor_type": "user",
				"actor_id": "user_1",
				"organization_id": "org_1",
				"user_id": "user_1",
				"resource_type": "api_key",
				"resource_id": "api_key_abc",
				"service": "api-key",
				"action": "created",
				"ip_address": "203.0.113.7",
				"user_agent": "test-agent",
				"environment": "development",
				"metadata": {"id": "api_key_abc", "name": "k", "start": "rl_prod_AbC", "object": "api_key"},
				"requestDetails": {
					"endpoint": "http://localhost/api/api-key/v1",
					"method": "POST",
					"userAgent": "test-agent",
					"ipAddress": "203.0.113.7",
					"statusCode": 201,
					"requestBody": {"name": "k"},
				},
			})
			.to_string()
		);
	}
}
