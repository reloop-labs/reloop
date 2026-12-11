//! Audit log entries for campaign changes. The publisher, the request info
//! extractor and the redaction live in `reloop_service::audit`; this is what
//! campaigns audits and what it removes.
//!
//! Audit logs are readable by every organization member and travel over
//! NATS (1 MB limit). The TS hook published the whole request body and
//! response, which put up to 50,000 CSV addresses and the full email HTML in
//! the log and silently dropped payloads over the limit (porting plan §5.4).
//! Those fields are replaced here, in the request body and the response.

use reloop_service::audit::AuditResource;
pub use reloop_service::audit::{AuditEntry, Outcome, RequestInfo, publish};

pub const RESOURCE: AuditResource = AuditResource {
	resource_type: "campaign",
	label: "campaign",
	service: "campaigns",
	id_prefix: "cmp_",
	drop_response_fields: &[],
	secret_fields: &["csvEmails", "content", "contentHtml", "variables"],
	header_map_fields: &[],
};

#[cfg(test)]
mod tests {
	use reloop_service::auth::{AuthContext, AuthType};
	use serde_json::json;

	use super::*;

	fn ctx() -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Apikey,
			api_key_id: Some("api_key_1".into()),
		}
	}

	fn request(url: &str) -> RequestInfo {
		RequestInfo {
			method: "POST".into(),
			url: url.into(),
			user_agent: Some("test-agent".into()),
			ip_address: Some("203.0.113.7".into()),
			content_type: Some("application/json".into()),
		}
	}

	#[test]
	fn create_entry_has_the_ts_shape_without_addresses_or_html() {
		let ctx = ctx();
		let request = request("http://localhost/api/campaigns/v1/create");
		let body = json!({
			"name": "Launch",
			"audienceType": "csv",
			"csvEmails": ["a@x.test", "b@x.test"],
			"contentHtml": "<p>hi a@x.test</p>",
			"content": [{"type": "p"}],
		});
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &RESOURCE,
			action: "created",
			success_status: 200,
			status: 200,
			outcome: Outcome::Success(json!({
				"id": "cmp_abc",
				"name": "Launch",
				"content": [{"type": "p"}],
				"contentHtml": "<p>hi a@x.test</p>",
			})),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		});
		let text = payload.to_string();
		assert!(!text.contains("a@x.test"), "{text}");
		assert!(!text.contains("<p>"), "{text}");
		assert_eq!(payload["event"], "campaign.created");
		assert_eq!(payload["service"], "campaigns");
		assert_eq!(payload["resource_type"], "campaign");
		assert_eq!(payload["resource_id"], "cmp_abc");
		assert_eq!(payload["actor_type"], "api_key");
		assert_eq!(payload["actor_id"], "api_key_1");
		assert_eq!(payload["metadata"]["name"], "Launch");
		assert_eq!(payload["requestDetails"]["requestBody"]["name"], "Launch");
	}

	#[test]
	fn failures_take_the_campaign_id_from_the_url() {
		let ctx = ctx();
		let request = request("http://localhost/api/campaigns/v1/cmp_xyz123/send");
		let error = reloop_service::ApiError::new(409, "Campaign cannot be sent");
		let payload = reloop_service::audit::payload(&AuditEntry {
			resource: &RESOURCE,
			action: "sent",
			success_status: 200,
			status: 409,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: None,
			environment: "production",
		});
		assert_eq!(payload["event"], "campaign.sent_failed");
		assert_eq!(payload["level"], "error");
		assert_eq!(payload["resource_id"], "cmp_xyz123");
		assert_eq!(payload["metadata"]["error"], "Campaign cannot be sent");
	}
}
