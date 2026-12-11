//! Audit log entries for template changes (`utils/audit-log.ts`). The
//! publisher, request info and redaction live in `reloop_service::audit`;
//! this is what the template service audits and what it removes.
//!
//! The TS hook published the whole request body and response, which put the
//! editor document and the composed HTML into every audit entry (readable by
//! all organization members, and often over NATS's 1 MB limit; porting plan
//! §5.12). Those fields are replaced here.

use reloop_service::audit::AuditResource;
pub use reloop_service::audit::{AuditEntry, Outcome, RequestInfo, publish};

/// Bulky or user-authored fields, replaced in bodies and responses.
const SECRET_FIELDS: &[&str] = &["content", "renderedHtml", "html"];

pub const TEMPLATE: AuditResource = AuditResource {
	resource_type: "template",
	label: "template",
	service: "template",
	id_prefix: "tmpl_",
	drop_response_fields: &[],
	secret_fields: SECRET_FIELDS,
	header_map_fields: &[],
};

pub const TEMPLATE_VERSION: AuditResource = AuditResource {
	resource_type: "template_version",
	label: "template_version",
	service: "template",
	id_prefix: "tmpl_ver_",
	drop_response_fields: &[],
	secret_fields: SECRET_FIELDS,
	header_map_fields: &[],
};

#[cfg(test)]
mod tests {
	use reloop_service::auth::{AuthContext, AuthType};
	use serde_json::json;

	use super::*;

	fn ctx(auth_type: AuthType) -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type,
			api_key_id: (auth_type == AuthType::Apikey).then(|| "key_1".to_string()),
		}
	}

	fn request(url: &str) -> RequestInfo {
		RequestInfo {
			method: "PUT".into(),
			url: url.into(),
			user_agent: Some("test-agent".into()),
			ip_address: Some("203.0.113.7".into()),
			content_type: Some("application/json".into()),
		}
	}

	#[test]
	fn entries_keep_the_ts_shape_without_content_or_html() {
		let ctx = ctx(AuthType::Apikey);
		let request = request("http://localhost/api/template/v1/tmpl_abc");
		let body = json!({ "name": "Welcome", "content": [{ "text": "secret plan" }], "renderedHtml": "<p>x</p>" });
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &TEMPLATE,
			action: "updated",
			success_status: 200,
			status: 200,
			outcome: Outcome::Success(json!({
				"id": "tmpl_abc",
				"name": "Welcome",
				"content": [{ "text": "secret plan" }],
			})),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		});
		let text = payload.to_string();
		assert!(!text.contains("secret plan"), "{text}");
		assert!(!text.contains("<p>"), "{text}");
		assert_eq!(payload["event"], "template.updated");
		assert_eq!(payload["service"], "template");
		assert_eq!(payload["resource_id"], "tmpl_abc");
		assert_eq!(payload["actor_type"], "api_key");
		assert_eq!(payload["actor_id"], "key_1");
		assert_eq!(payload["metadata"]["name"], "Welcome");
	}

	#[test]
	fn failures_take_the_id_from_the_url() {
		let ctx = ctx(AuthType::Session);
		let request = request("http://localhost/api/template/v1/tmpl_abc/versions/tmpl_ver_xyz");
		let error = reloop_service::ApiError::new(404, "Version not found");
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &TEMPLATE_VERSION,
			action: "deleted",
			success_status: 200,
			status: 404,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: None,
			environment: "production",
		});
		assert_eq!(payload["event"], "template_version.deleted_failed");
		assert_eq!(payload["resource_id"], "tmpl_ver_xyz");
		assert_eq!(payload["actor_type"], "user");
		assert_eq!(payload["metadata"]["error"], "Version not found");
	}
}
