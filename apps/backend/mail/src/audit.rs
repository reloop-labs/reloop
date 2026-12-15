//! `utils/audit-log.ts` (`auditLogHook({ resourceType: "email", action })`):
//! after `POST /v1/send` (`sent`), `/v1/send/batch` (`batch_sent`) and
//! `/v1/resend/:id` (`sent`), a `log.created` event is published, fire and
//! forget. The admin resend is not audited (the TS had no hook there).
//!
//! Built on `reloop_service::audit` (shared redaction, IP policy, payload
//! shape) with the mail hook's differences applied:
//! - on success the resource id is the response's `id`, else its
//!   `messageId`, and the metadata gets `email_log_id` (appended last);
//! - a batch body is an array, which the TS recorded as `requestBody`
//!   (`typeof body === "object"`);
//! - without an id in the response, the first `/email_<alnum>` in the URL.
//!
//! Usage in a handler:
//!
//! ```ignore
//! let result = send(...).await;
//! let (status, outcome) = match &result {
//!     Ok(body) => (200, Outcome::Success(serde_json::to_value(body)?)),
//!     Err(error) => (error.status.as_u16(), Outcome::Failure(&error.body)),
//! };
//! audit::publish(&state, "sent", status, outcome, &auth.ctx, &request, Some(&raw_body));
//! ```

use reloop_service::{
	ApiError,
	audit::{self, AuditEntry, AuditResource, Outcome, RequestInfo},
	auth::{AuthContext, AuthType},
	bus::events,
};
use serde_json::{Value, json};

use crate::{auth::MailAuthRejection, state::AppState};

/// `resourceType: "email"`, `service: "mail"`.
pub const EMAIL: AuditResource = AuditResource {
	resource_type: "email",
	label: "email",
	service: "mail",
	id_prefix: "email_",
	drop_response_fields: &[],
	secret_fields: &[],
	header_map_fields: &[],
};

/// The `log.created` payload for a mail route (see the module docs).
/// `ctx` is `None` where the TS hook ran before `auth` resolved (a refused
/// or unparsable/invalid request): no organization, user or actor id, and
/// `actor_type: "user"`.
pub fn payload(
	action: &str,
	status: u16,
	outcome: Outcome<'_>,
	ctx: Option<&AuthContext>,
	request: &RequestInfo,
	request_body: Option<&Value>,
	environment: &str,
) -> Value {
	let nobody = AuthContext {
		user_id: String::new(),
		organization_id: None,
		platform_role: None,
		auth_type: AuthType::Session,
		api_key_id: None,
	};
	let success_response = match &outcome {
		Outcome::Success(Value::Object(response)) => Some(response.clone()),
		_ => None,
	};
	let entry = AuditEntry {
		resource: &EMAIL,
		action,
		success_status: 200,
		status,
		outcome,
		ctx: ctx.unwrap_or(&nobody),
		request,
		request_body,
		environment,
	};
	let mut payload = audit::payload(&entry);
	let is_success = (200..300).contains(&status);

	if is_success && let Some(response) = success_response {
		let resource_id = response
			.get("id")
			.and_then(Value::as_str)
			.or_else(|| response.get("messageId").and_then(Value::as_str))
			.map(str::to_string);
		if let Some(resource_id) = resource_id {
			payload["resource_id"] = Value::String(resource_id.clone());
			if let Some(metadata) = payload["metadata"].as_object_mut() {
				metadata.insert("email_log_id".into(), Value::String(resource_id));
			}
		}
	}
	// In the TS hook Elysia passed no `response` for a thrown error (every
	// failure but the 429, whose metadata comes from the status), so the
	// metadata stayed `{}`; recorded in Bun.
	if !is_success && status != 429 {
		payload["metadata"] = json!({});
	}
	if let Some(body @ Value::Array(_)) = request_body {
		payload["requestDetails"]["requestBody"] = audit::redact(&EMAIL, body.clone());
	}
	if ctx.is_none()
		&& let Some(fields) = payload.as_object_mut()
	{
		fields.shift_remove("actor_id");
		fields.shift_remove("user_id");
	}
	payload
}

/// The `log.created` payload for a request the `auth` macro refused. The
/// TS hook ran for those too, with no organization, user or actor id
/// (`actor_type: "user"`); the 401 gave `{ error: "[object Object]" }`.
pub fn rejected_payload(
	action: &str,
	rejection: &MailAuthRejection,
	request: &RequestInfo,
	environment: &str,
) -> Value {
	let unauthenticated;
	let error = match rejection {
		MailAuthRejection::Unauthenticated => {
			unauthenticated = ApiError::new(401, crate::auth::AUTHENTICATION_REQUIRED);
			&unauthenticated
		}
		MailAuthRejection::Error(error) => error,
	};
	let mut payload = payload(
		action,
		error.status.as_u16(),
		Outcome::Failure(&error.body),
		None,
		request,
		None,
		environment,
	);
	// The macro's `status(401, {...})` reached the hook as Elysia's status
	// response object: `String(response)`. A refusal it threw (the
	// delegated key's 403) left the metadata `{}` like any thrown error.
	if matches!(rejection, MailAuthRejection::Unauthenticated) {
		payload["metadata"] = json!({ "error": "[object Object]" });
	}
	payload
}

/// [`rejected_payload`], published in the background.
pub fn publish_rejected(
	state: &AppState,
	action: &str,
	rejection: &MailAuthRejection,
	request: &RequestInfo,
) {
	spawn_publish(
		state,
		rejected_payload(action, rejection, request, state.config.audit_environment()),
	);
}

/// Publishes in the background; a failure is only logged.
pub fn publish(
	state: &AppState,
	action: &str,
	status: u16,
	outcome: Outcome<'_>,
	ctx: Option<&AuthContext>,
	request: &RequestInfo,
	request_body: Option<&Value>,
) {
	let payload = payload(
		action,
		status,
		outcome,
		ctx,
		request,
		request_body,
		state.config.audit_environment(),
	);
	spawn_publish(state, payload);
}

fn spawn_publish(state: &AppState, payload: Value) {
	let bus = state.bus.clone();
	tokio::spawn(async move {
		if let Err(error) = bus.publish(events::LOG_CREATED, &payload).await {
			tracing::error!(error = %format!("{error:#}"), "Audit log publish failed");
		}
	});
}

#[cfg(test)]
mod tests {
	use std::net::SocketAddr;

	use axum::{
		extract::{ConnectInfo, FromRequestParts},
		http::Request,
	};
	use reloop_service::{ApiError, auth::AuthType};
	use serde_json::json;

	use super::*;

	fn ctx(auth_type: AuthType, api_key_id: Option<&str>) -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type,
			api_key_id: api_key_id.map(Into::into),
		}
	}

	async fn request_info(headers: &[(&str, &str)]) -> RequestInfo {
		let mut builder = Request::builder().uri("http://localhost/api/mail/v1");
		for (name, value) in headers {
			builder = builder.header(*name, *value);
		}
		let mut request = builder.body(()).unwrap();
		request
			.extensions_mut()
			.insert(ConnectInfo("10.0.0.9:5000".parse::<SocketAddr>().unwrap()));
		let (mut parts, ()) = request.into_parts();
		let Ok(crate::routes::send::AuditRequest(info)) =
			crate::routes::send::AuditRequest::from_request_parts(&mut parts, &()).await;
		info
	}

	/// `test/audit-log-ip.test.ts`.
	#[tokio::test]
	async fn records_the_proxys_forwarded_for_entry_not_the_forged_one() {
		let info = request_info(&[
			("x-forwarded-for", "6.6.6.6, 203.0.113.7"),
			("x-real-ip", "7.7.7.7"),
			("cf-connecting-ip", "8.8.8.8"),
		])
		.await;
		let p = payload(
			"created",
			200,
			Outcome::Success(json!({"id": "x_1"})),
			Some(&ctx(AuthType::Session, None)),
			&info,
			None,
			"development",
		);
		assert_eq!(p["ip_address"], "203.0.113.7");
		assert_eq!(p["requestDetails"]["ipAddress"], "203.0.113.7");
	}

	/// `test/audit-log-ip.test.ts` gave the hook a `server` with the socket
	/// peer; Elysia's `afterResponse` context has none, so live (in Bun) the
	/// entry has no IP without a proxy header.
	#[tokio::test]
	async fn ignores_x_real_ip_and_cf_connecting_ip_without_a_proxy_header() {
		let info = request_info(&[("x-real-ip", "7.7.7.7"), ("cf-connecting-ip", "8.8.8.8")]).await;
		let p = payload(
			"created",
			200,
			Outcome::Success(json!({"id": "x_1"})),
			Some(&ctx(AuthType::Session, None)),
			&info,
			None,
			"development",
		);
		assert!(p.get("ip_address").is_none());
		assert!(p["requestDetails"].get("ipAddress").is_none());
	}

	#[tokio::test]
	async fn success_records_email_log_id_and_message_id_fallback() {
		let info = request_info(&[]).await;
		let p = payload(
			"sent",
			200,
			Outcome::Success(
				json!({"success": true, "messageId": "m_1", "status": "sent", "timestamp": "t", "id": "e_1"}),
			),
			Some(&ctx(AuthType::Apikey, Some("key_1"))),
			&info,
			Some(&json!({"from": "a@b.com"})),
			"production",
		);
		assert_eq!(p["event"], "email.sent");
		assert_eq!(p["resource_id"], "e_1");
		assert_eq!(p["metadata"]["email_log_id"], "e_1");
		assert_eq!(p["actor_type"], "api_key");
		assert_eq!(p["actor_id"], "key_1");
		assert_eq!(p["service"], "mail");
		let keys: Vec<&String> = p["metadata"].as_object().unwrap().keys().collect();
		assert_eq!(keys.last().unwrap().as_str(), "email_log_id");

		let p = payload(
			"sent",
			200,
			Outcome::Success(json!({"messageId": "m_2"})),
			Some(&ctx(AuthType::Session, None)),
			&info,
			None,
			"production",
		);
		assert_eq!(p["resource_id"], "m_2");
		assert_eq!(p["metadata"]["email_log_id"], "m_2");
	}

	#[tokio::test]
	async fn failures_and_rate_limits() {
		let info = request_info(&[]).await;
		let error = ApiError::new(400, "Invalid sender address")
			.why("w")
			.fix("f");
		let p = payload(
			"batch_sent",
			400,
			Outcome::Failure(&error.body),
			Some(&ctx(AuthType::Session, None)),
			&info,
			Some(&json!([{"from": "a@b.com"}])),
			"development",
		);
		assert_eq!(p["event"], "email.batch_sent_failed");
		assert_eq!(p["level"], "error");
		// Elysia gave the hook no response for a thrown error (in Bun).
		assert_eq!(p["metadata"], json!({}));
		assert_eq!(p["requestDetails"]["requestBody"][0]["from"], "a@b.com");

		let error = ApiError::new(429, "Too Many Requests");
		let p = payload(
			"sent",
			429,
			Outcome::Failure(&error.body),
			Some(&ctx(AuthType::Session, None)),
			&info,
			None,
			"development",
		);
		assert_eq!(p["event"], "email.sent_rate_limited");
		assert_eq!(p["level"], "warn");
		assert_eq!(
			p["metadata"]["message"],
			"Rate limit exceeded during email sent"
		);
	}

	/// The TS hook also ran for requests `auth` refused: no organization,
	/// user or actor id; the 401's status object stringified (in Bun).
	#[tokio::test]
	async fn auth_refusals_are_audited_without_an_organization() {
		let info = request_info(&[]).await;
		let p = rejected_payload(
			"sent",
			&MailAuthRejection::Unauthenticated,
			&info,
			"development",
		);
		assert_eq!(p["event"], "email.sent_failed");
		assert_eq!(p["level"], "error");
		assert_eq!(p["actor_type"], "user");
		assert_eq!(p["metadata"], json!({"error": "[object Object]"}));
		assert_eq!(p["requestDetails"]["statusCode"], 401);
		for field in ["actor_id", "user_id", "organization_id"] {
			assert!(p.get(field).is_none(), "{field}");
		}

		let p = rejected_payload(
			"batch_sent",
			&MailAuthRejection::Error(crate::errors::delegated_api_key_invalid()),
			&info,
			"development",
		);
		assert_eq!(p["event"], "email.batch_sent_failed");
		assert_eq!(p["metadata"], json!({}));
		assert_eq!(p["requestDetails"]["statusCode"], 403);
	}
}
