//! Audit log entries (`log.created`) for webhook changes, through the shared
//! publisher in `reloop_service::audit` (`audit-log.ts`).
//!
//! Audit events are readable by every organization member, so they never
//! carry a signing secret or a customer's custom auth header values:
//! - `secret`, `rawBody` and `signature` are replaced with `[redacted]`
//!   wherever they appear (create/reveal/rotate responses, update bodies);
//! - header maps (`customHeaders`, `headers`, `requestHeaders`) keep their
//!   names and lose their values;
//! - the shared redactor also scrubs Reloop API keys and secret-named fields.

use reloop_service::audit::AuditResource;
pub use reloop_service::audit::{AuditEntry, Outcome, RequestInfo, publish};

pub const WEBHOOK: AuditResource = AuditResource {
	resource_type: "webhook",
	label: "webhook",
	service: "webhook",
	id_prefix: "wh_",
	drop_response_fields: &[],
	secret_fields: &["secret", "rawBody", "signature"],
	header_map_fields: &["customHeaders", "headers", "requestHeaders"],
};

#[cfg(test)]
mod tests {
	use reloop_service::{
		ApiError,
		audit::payload,
		auth::{AuthContext, AuthType},
	};
	use serde_json::json;

	use super::*;

	fn ctx() -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		}
	}

	fn request(url: &str) -> RequestInfo {
		RequestInfo {
			method: "PATCH".into(),
			url: url.into(),
			user_agent: Some("ua".into()),
			ip_address: Some("203.0.113.7".into()),
			content_type: Some("application/json".into()),
		}
	}

	#[test]
	fn secrets_and_header_values_never_reach_the_audit_log() {
		let ctx = ctx();
		let request = request("http://localhost/api/webhook/v1/wh_abc");
		let body = json!({
			"secret": "whsec_chosen_by_admin",
			"customHeaders": {"X-Shopify-Access-Token": "shpat_live_value"},
		});
		let response = json!({
			"id": "wh_abc",
			"secret": "whsec_plaintext_on_create",
			"customHeaders": {"X-Shopify-Access-Token": "shpat_live_value"},
		});
		let payload = payload(&AuditEntry {
			resource: &WEBHOOK,
			action: "updated",
			success_status: 200,
			status: 200,
			outcome: Outcome::Success(response),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "production",
		});
		let text = payload.to_string();
		for secret in [
			"whsec_chosen_by_admin",
			"whsec_plaintext_on_create",
			"shpat_live_value",
		] {
			assert!(!text.contains(secret), "{secret} leaked: {text}");
		}
		assert!(text.contains("X-Shopify-Access-Token"));
		assert_eq!(payload["event"], "webhook.updated");
		assert_eq!(payload["resource_id"], "wh_abc");
		assert_eq!(payload["service"], "webhook");
		assert_eq!(payload["ip_address"], "203.0.113.7");
	}

	#[test]
	fn failures_take_the_id_from_the_url() {
		let ctx = ctx();
		let request = request("http://localhost/api/webhook/v1/wh_target1/rotate-secret");
		let error = ApiError::new(403, "Not allowed").why("w").fix("f");
		let payload = payload(&AuditEntry {
			resource: &WEBHOOK,
			action: "secret_rotated",
			success_status: 200,
			status: 403,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: None,
			environment: "development",
		});
		assert_eq!(payload["event"], "webhook.secret_rotated_failed");
		assert_eq!(payload["level"], "error");
		assert_eq!(payload["resource_id"], "wh_target1");
		assert_eq!(payload["metadata"]["error"], "Not allowed");
	}
}
