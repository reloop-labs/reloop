//! Audit log entries for automation and custom event changes. The publisher,
//! the request info extractor and the redaction live in
//! `reloop_service::audit`; this is what workflow audits.
//!
//! The TS service published none. Changes to what mails contacts (create,
//! update, activate, pause, delete) are now in the organization's audit log.
//! Tracking events and enrolling contacts are data-plane calls (one per
//! event), so they are not audited. Legacy send steps can carry an HTML body
//! in their graph data; it is replaced.

use reloop_service::audit::AuditResource;
pub use reloop_service::audit::{AuditEntry, Outcome, RequestInfo, publish};

pub const AUTOMATION: AuditResource = AuditResource {
	resource_type: "automation",
	label: "automation",
	service: "workflow",
	id_prefix: "auto_",
	drop_response_fields: &[],
	secret_fields: &["html", "text"],
	header_map_fields: &[],
};

pub const CUSTOM_EVENT: AuditResource = AuditResource {
	resource_type: "custom_event",
	label: "event",
	service: "workflow",
	id_prefix: "evt_",
	drop_response_fields: &[],
	secret_fields: &[],
	header_map_fields: &[],
};

#[cfg(test)]
mod tests {
	use reloop_service::auth::{AuthContext, AuthType};
	use serde_json::json;

	use super::*;

	#[test]
	fn automation_entries_drop_legacy_html_and_find_the_id() {
		let ctx = AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		let request = RequestInfo {
			method: "PATCH".into(),
			url: "http://localhost/api/workflow/v1/automations/auto_abc1".into(),
			user_agent: Some("test".into()),
			ip_address: None,
			content_type: Some("application/json".into()),
		};
		let body = json!({"graph": {"nodes": [{"data": {"html": "<p>secret@x.test</p>"}}]}});
		let error = reloop_service::ApiError::new(404, "Automation not found");
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &AUTOMATION,
			action: "updated",
			success_status: 200,
			status: 404,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		});
		assert!(!payload.to_string().contains("secret@x.test"));
		assert_eq!(payload["event"], "automation.updated_failed");
		assert_eq!(payload["resource_id"], "auto_abc1");
		assert_eq!(payload["service"], "workflow");
	}
}
