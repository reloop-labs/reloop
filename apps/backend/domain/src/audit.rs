//! Audit log entries, a port of `src/utils/audit-log.ts` (`auditLogHook`):
//! after an audited request a `log.created` event is published (fire and
//! forget) with the same fields the TS hook sent.
//!
//! A handler that the TS route gave `afterResponse: auditLogHook({...})`
//! takes a [`RequestInfo`] (and its body as `serde_json::Value` when it had
//! one) and ends with [`respond`], or [`respond_limited`] when the TS route
//! also had `rateLimit: true` (so the 429 is audited too):
//!
//! ```ignore
//! pub async fn delete_domain(
//!     State(state): State<AppState>,
//!     Auth(ctx): Auth,
//!     request: RequestInfo,
//!     Path(domain_id): Path<String>,
//! ) -> Response {
//!     let result = async { /* ... */ Ok(response) }.await;
//!     audit::respond(&state, &ctx, &request, None, &audit::DELETED, StatusCode::OK, result)
//! }
//! ```
//!
//! Secrets: the TS `redactSecrets` field list (`privateKey`, `password`,
//! `passwordEnc`, `secret`, `apiKey`, `xApiKey`, `token`, `authorization`,
//! `cookie`, compared without case, `-` or `_`) is applied first, then the
//! shared `reloop_service::redact::redact_secrets` (API keys anywhere). The
//! URL and user agent go through `redact_text`.

use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use axum::{extract::FromRequestParts, http::request::Parts};
use reloop_service::middleware::client_ip::client_ip;
use reloop_service::{
	ApiResult,
	auth::{AuthContext, AuthType},
	bus::{Bus, events},
	redact::{redact_secrets, redact_text},
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use reloop_service::middleware::route_limit::RouteLimit;

use crate::{route_limit, state::AppState};

pub const REDACTED: &str = "[redacted]";

/// What the audit entry records about the HTTP request
/// (`reloop_service::audit::RequestInfo`), with the TS hook's client IP:
/// `clientIp(request.headers, server?.requestIP(request)?.address)` ran in
/// an `afterResponse` hook whose context had no `server`, so the IP comes
/// from the proxy headers alone and is absent without them.
#[derive(Debug, Clone)]
pub struct RequestInfo {
	pub method: String,
	/// The full request URL as the client sent it (`request.url`).
	pub url: String,
	pub user_agent: Option<String>,
	pub ip_address: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for RequestInfo {
	type Rejection = std::convert::Infallible;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let reloop_service::audit::RequestInfo {
			method,
			url,
			user_agent,
			..
		} = reloop_service::audit::RequestInfo::from_request_parts(parts, state).await?;
		Ok(Self {
			method,
			url,
			user_agent,
			ip_address: client_ip(&parts.headers, None).map(|ip| ip.to_string()),
		})
	}
}

/// `AuditLogHookOptions`.
#[derive(Debug, Clone, Copy)]
pub struct AuditSpec {
	pub action: &'static str,
	/// `successStatus` (default 200).
	pub success_status: u16,
	/// `resourceType` (default `domain`).
	pub resource_type: &'static str,
	/// Replaces `requestDetails.method` (`SMTP` for log-incoming).
	pub method: Option<&'static str>,
	/// Replaces `requestDetails.endpoint` (`smtp` for log-incoming).
	pub endpoint: Option<&'static str>,
}

impl AuditSpec {
	/// `auditLogHook({ action, successStatus })` on a domain route.
	pub const fn domain(action: &'static str, success_status: u16) -> Self {
		Self {
			action,
			success_status,
			resource_type: "domain",
			method: None,
			endpoint: None,
		}
	}
}

/// `POST /v1/create`.
pub const CREATED: AuditSpec = AuditSpec::domain("created", 201);
/// `PATCH /v1/{domain_id}`.
pub const UPDATED: AuditSpec = AuditSpec::domain("updated", 200);
/// `DELETE /v1/{domain_id}`.
pub const DELETED: AuditSpec = AuditSpec::domain("deleted", 200);
/// `POST /v1/verify/{domain_id}`.
pub const VERIFIED: AuditSpec = AuditSpec::domain("verified", 200);
/// `POST /v1/verify/{domain_id}/forward-dns`.
pub const FORWARDED: AuditSpec = AuditSpec::domain("forwarded", 200);
/// `POST /v1/log-incoming`: `{resourceType: "email", action: "sent",
/// method: "SMTP", endpoint: "smtp"}`.
pub const EMAIL_SENT: AuditSpec = AuditSpec {
	action: "sent",
	success_status: 200,
	resource_type: "email",
	method: Some("SMTP"),
	endpoint: Some("smtp"),
};

/// The TS `SECRET_FIELDS`, compared without case, `-` or `_`.
const SECRET_FIELDS: [&str; 9] = [
	"privatekey",
	"password",
	"passwordenc",
	"secret",
	"apikey",
	"xapikey",
	"token",
	"authorization",
	"cookie",
];

/// `isSecretField`.
pub fn is_secret_field(name: &str) -> bool {
	let normalized: String = name
		.chars()
		.filter(|c| !matches!(c, '-' | '_'))
		.flat_map(char::to_lowercase)
		.collect();
	SECRET_FIELDS.contains(&normalized.as_str())
}

/// `redactSecrets`: secret-named fields replaced at any depth (bounded at
/// 20 levels like the TS), `null` values left alone; then the shared
/// redaction.
pub fn redact(value: Value) -> Value {
	redact_secrets(redact_named(value, 0))
}

fn redact_named(value: Value, depth: usize) -> Value {
	if depth > 20 {
		return value;
	}
	match value {
		Value::Array(items) => Value::Array(
			items
				.into_iter()
				.map(|item| redact_named(item, depth + 1))
				.collect(),
		),
		Value::Object(map) => Value::Object(
			map.into_iter()
				.map(|(key, inner)| {
					let inner = if is_secret_field(&key) && !inner.is_null() {
						Value::String(REDACTED.into())
					} else {
						redact_named(inner, depth + 1)
					};
					(key, inner)
				})
				.collect(),
		),
		other => other,
	}
}

/// The first `/domain_<alphanumerics>` in the URL, without the slash.
fn domain_id_in_url(url: &str) -> Option<&str> {
	let mut from = 0;
	while let Some(found) = url[from..].find("/domain_") {
		let start = from + found + 1;
		let rest = &url[start + "domain_".len()..];
		let run = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
		if run > 0 {
			return Some(&url[start..start + "domain_".len() + run]);
		}
		from = start;
	}
	None
}

fn put(map: &mut Map<String, Value>, key: &str, value: Option<impl Into<Value>>) {
	if let Some(value) = value {
		map.insert(key.to_string(), value.into());
	}
}

/// The `log.created` payload the TS hook published. `response` is the JSON
/// body that was sent (success value or error body), `request_body` the
/// parsed JSON body when there was one.
pub fn payload(
	spec: &AuditSpec,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	status: u16,
	response: Option<&Value>,
	environment: &str,
) -> Value {
	let resource_type = spec.resource_type;
	let action = spec.action;
	let is_success = status == spec.success_status || (200..300).contains(&status);

	let mut level = "info";
	let mut event = format!("{resource_type}.{action}");
	let mut resource_id: Option<String> = None;
	let metadata = if is_success {
		match response {
			Some(Value::Object(result)) => {
				resource_id = match result.get("id") {
					Some(id) => id.as_str().map(str::to_string),
					None => result
						.get("domain")
						.and_then(|d| d.get("id"))
						.and_then(Value::as_str)
						.map(str::to_string),
				};
				let mut metadata = redact(Value::Object(result.clone()));
				if let (Some(id), "email", Value::Object(map)) =
					(&resource_id, resource_type, &mut metadata)
				{
					map.insert("email_log_id".into(), id.clone().into());
				}
				metadata
			}
			_ => json!({ "status": status }),
		}
	} else if status == 429 {
		level = "warn";
		event = format!("{resource_type}.{action}_rate_limited");
		json!({ "message": format!("Rate limit exceeded during {resource_type} {action}") })
	} else {
		level = "error";
		event = format!("{resource_type}.{action}_failed");
		let mut metadata = Map::new();
		match response {
			Some(Value::Object(error)) => {
				if let Some(message) = error.get("message") {
					metadata.insert("error".into(), message.clone());
				}
				for field in ["why", "fix", "link"] {
					if let Some(Value::String(text)) = error.get(field) {
						metadata.insert(field.into(), text.clone().into());
					}
				}
			}
			Some(Value::Null) | None => {}
			Some(other) => {
				metadata.insert("error".into(), other.to_string().into());
			}
		}
		Value::Object(metadata)
	};

	let url = redact_text(&request.url).into_owned();
	let user_agent = request
		.user_agent
		.as_deref()
		.map(|ua| redact_text(ua).into_owned());
	let resource_id = resource_id.or_else(|| domain_id_in_url(&url).map(str::to_string));

	let is_api_key = ctx.auth_type == AuthType::Apikey || ctx.api_key_id.is_some();
	let (actor_type, actor_id) = if is_api_key {
		("api_key", ctx.api_key_id.clone())
	} else {
		("user", Some(ctx.user_id.clone()))
	};

	let mut details = Map::new();
	details.insert(
		"endpoint".into(),
		spec.endpoint.map_or(url, str::to_string).into(),
	);
	details.insert(
		"method".into(),
		spec.method.unwrap_or(&request.method).into(),
	);
	put(&mut details, "userAgent", user_agent.clone());
	put(&mut details, "ipAddress", request.ip_address.clone());
	details.insert("statusCode".into(), status.into());
	details.insert(
		"requestBody".into(),
		request_body
			.filter(|body| body.is_object())
			.map(|body| redact(body.clone()))
			.unwrap_or(Value::Null),
	);

	let mut payload = Map::new();
	payload.insert("event".into(), event.into());
	payload.insert("level".into(), level.into());
	payload.insert("actor_type".into(), actor_type.into());
	put(&mut payload, "actor_id", actor_id);
	put(&mut payload, "organization_id", ctx.organization_id.clone());
	payload.insert("user_id".into(), ctx.user_id.clone().into());
	payload.insert("resource_type".into(), resource_type.into());
	put(&mut payload, "resource_id", resource_id);
	payload.insert("service".into(), "domain".into());
	payload.insert("action".into(), action.into());
	put(&mut payload, "ip_address", request.ip_address.clone());
	put(&mut payload, "user_agent", user_agent);
	payload.insert("environment".into(), environment.into());
	payload.insert("metadata".into(), metadata);
	payload.insert("requestDetails".into(), Value::Object(details));
	Value::Object(payload)
}

/// The entry the hook published when it ran before authentication had
/// resolved (a refused body on log-incoming): a `user` actor without an id,
/// no organization or user, empty metadata.
pub fn publish_unauthenticated(
	state: &AppState,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	status: u16,
) {
	publish(
		&state.bus,
		unauthenticated_payload(
			request,
			request_body,
			spec,
			status,
			state.config.environment(),
		),
	);
}

fn unauthenticated_payload(
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	status: u16,
	environment: &str,
) -> Value {
	let nobody = AuthContext {
		user_id: String::new(),
		organization_id: None,
		platform_role: None,
		auth_type: AuthType::Session,
		api_key_id: None,
	};
	let mut payload = payload(
		spec,
		&nobody,
		request,
		request_body,
		status,
		None,
		environment,
	);
	if let Value::Object(map) = &mut payload {
		map.remove("actor_id");
		map.remove("user_id");
	}
	payload
}

/// Publishes in the background; a failure is only logged (`.catch(console.error)`).
pub fn publish(bus: &Bus, payload: Value) {
	let bus = bus.clone();
	tokio::spawn(async move {
		if let Err(error) = bus.publish(events::LOG_CREATED, &payload).await {
			tracing::error!(error = %format!("{error:#}"), "Audit log publish failed");
		}
	});
}

/// A response body and, when it differs, what the audit hook saw (the
/// controller's raw return value before Elysia normalized the response).
pub type AuditedBody = (Value, Option<Value>);

/// Answers `result` (with `success` when it is `Ok`) and publishes its
/// audit entry: the audited value when given, else the body.
pub fn respond_audited(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	success: StatusCode,
	result: ApiResult<AuditedBody>,
) -> Response {
	let (status, body, hook_response) = hook_view(success, result);
	publish(
		&state.bus,
		payload(
			spec,
			ctx,
			request,
			request_body,
			status.as_u16(),
			hook_response.as_ref(),
			state.config.environment(),
		),
	);
	(status, Json(body)).into_response()
}

/// The status, the response body and what the hook saw as `response`: the
/// audited value (else the body) on success. A thrown error reached the
/// hook as `response: undefined`, so a failure records empty metadata.
fn hook_view(
	success: StatusCode,
	result: ApiResult<AuditedBody>,
) -> (StatusCode, Value, Option<Value>) {
	match result {
		Ok((body, audited)) => {
			let seen = audited.unwrap_or_else(|| body.clone());
			(success, body, Some(seen))
		}
		Err(error) => (error.status, json!(*error.body), None),
	}
}

/// [`respond_audited`] for a route that also has `rateLimit: true`: counts
/// the request against `limit` (per organization), answers the 429 instead
/// of running `handler` when over it, audits whatever is answered (a 429 is
/// `<type>.<action>_rate_limited`), and sets the limit's headers.
#[allow(clippy::too_many_arguments)]
pub async fn respond_audited_limited(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	success: StatusCode,
	limit: &RouteLimit,
	handler: impl Future<Output = ApiResult<AuditedBody>>,
) -> Response {
	let outcome = route_limit::check(state, ctx, limit).await;
	let mut response = match &outcome {
		Some(outcome) if outcome.limited => {
			publish(
				&state.bus,
				payload(
					spec,
					ctx,
					request,
					request_body,
					StatusCode::TOO_MANY_REQUESTS.as_u16(),
					None,
					state.config.environment(),
				),
			);
			route_limit::too_many_requests(limit, outcome)
		}
		_ => respond_audited(
			state,
			ctx,
			request,
			request_body,
			spec,
			success,
			handler.await,
		),
	};
	if let Some(outcome) = outcome {
		route_limit::set_headers(&mut response, limit, &outcome);
	}
	response
}

/// A handler result as a body that is also what gets audited.
fn body_of<T: Serialize>(result: ApiResult<T>) -> ApiResult<AuditedBody> {
	let value = result?;
	let body = serde_json::to_value(&value).map_err(reloop_service::ApiError::internal)?;
	Ok((body, None))
}

/// Turns a handler result into the response and publishes its audit entry:
/// `success` is the status of a successful result (201 for create).
pub fn respond<T: Serialize>(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	success: StatusCode,
	result: ApiResult<T>,
) -> Response {
	respond_audited(
		state,
		ctx,
		request,
		request_body,
		spec,
		success,
		body_of(result),
	)
}

/// [`respond`] for a route that also has `rateLimit: true` (see
/// [`respond_audited_limited`]).
#[allow(clippy::too_many_arguments)]
pub async fn respond_limited<T: Serialize>(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	request_body: Option<&Value>,
	spec: &AuditSpec,
	success: StatusCode,
	limit: &RouteLimit,
	handler: impl Future<Output = ApiResult<T>>,
) -> Response {
	respond_audited_limited(
		state,
		ctx,
		request,
		request_body,
		spec,
		success,
		limit,
		async { body_of(handler.await) },
	)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	const PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIEv...\n-----END PRIVATE KEY-----";

	fn ctx() -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		}
	}

	fn request(url: &str, method: &str) -> RequestInfo {
		RequestInfo {
			method: method.into(),
			url: url.into(),
			user_agent: Some("test-agent".into()),
			ip_address: Some("203.0.113.7".into()),
		}
	}

	/// `audit-log-redact.test.ts`: DKIM private keys in the response.
	#[test]
	fn dkim_private_keys_in_the_response_are_redacted() {
		let response = json!({
			"id": "domain_1",
			"domain": "example.com",
			"dnsRecords": [
				{ "id": "dns_1", "recordTypeName": "DKIM", "privateKey": PEM, "createdAt": "2026-01-01T00:00:00.000Z" },
				{ "id": "dns_2", "recordTypeName": "SPF", "private_key": PEM },
			],
		});
		let p = payload(
			&CREATED,
			&ctx(),
			&request("http://localhost/api/domain/v1/create", "POST"),
			Some(&json!({ "domain": "example.com" })),
			201,
			Some(&response),
			"development",
		);
		assert!(!p.to_string().contains("PRIVATE KEY"));
		assert_eq!(p["metadata"]["domain"], "example.com");
		assert_eq!(p["metadata"]["dnsRecords"][0]["privateKey"], REDACTED);
		assert_eq!(
			p["metadata"]["dnsRecords"][0]["createdAt"],
			"2026-01-01T00:00:00.000Z"
		);
		assert_eq!(p["metadata"]["dnsRecords"][1]["private_key"], REDACTED);
		assert_eq!(p["event"], "domain.created");
		assert_eq!(p["resource_id"], "domain_1");
	}

	/// `audit-log-redact.test.ts`: passwords in the request body.
	#[test]
	fn passwords_in_the_request_body_are_redacted() {
		let spec = AuditSpec {
			resource_type: "smtp_provider",
			..AuditSpec::domain("created", 200)
		};
		let p = payload(
			&spec,
			&ctx(),
			&request("http://localhost/api/domain/v1/smtp-providers", "POST"),
			Some(&json!({ "host": "smtp.example.com", "password": "hunter2" })),
			200,
			Some(&json!({ "id": "smtp_1" })),
			"development",
		);
		assert_eq!(
			p["requestDetails"]["requestBody"],
			json!({ "host": "smtp.example.com", "password": REDACTED })
		);
	}

	#[test]
	fn failures_rate_limits_and_url_ids() {
		let error = json!({ "code": "not_found", "message": "Domain not found", "why": "w", "fix": "f", "link": "l" });
		let p = payload(
			&DELETED,
			&ctx(),
			&request("http://localhost/api/domain/v1/domain_abc123", "DELETE"),
			None,
			404,
			Some(&error),
			"production",
		);
		assert_eq!(p["event"], "domain.deleted_failed");
		assert_eq!(p["level"], "error");
		assert_eq!(
			p["metadata"],
			json!({ "error": "Domain not found", "why": "w", "fix": "f", "link": "l" })
		);
		assert_eq!(p["resource_id"], "domain_abc123");
		assert_eq!(p["requestDetails"]["requestBody"], Value::Null);
		assert_eq!(p["environment"], "production");

		let p = payload(
			&UPDATED,
			&ctx(),
			&request("http://localhost/api/domain/v1/x", "PATCH"),
			None,
			429,
			None,
			"development",
		);
		assert_eq!(p["event"], "domain.updated_rate_limited");
		assert_eq!(p["level"], "warn");
		assert_eq!(
			p["metadata"]["message"],
			"Rate limit exceeded during domain updated"
		);
		assert!(p.get("resource_id").is_none());
	}

	#[test]
	fn thrown_errors_record_empty_metadata() {
		let error = reloop_service::ApiError::new(404, "Domain not found").why("w");
		let (status, body, seen) = hook_view(StatusCode::OK, Err(error));
		assert_eq!(status, StatusCode::NOT_FOUND);
		assert_eq!(body["message"], "Domain not found");
		assert!(seen.is_none());
		let p = payload(
			&DELETED,
			&ctx(),
			&request("http://localhost/api/domain/v1/x", "DELETE"),
			None,
			404,
			seen.as_ref(),
			"development",
		);
		assert_eq!(p["metadata"], json!({}));

		let (_, _, seen) = hook_view(StatusCode::OK, Ok((json!({"id": "a"}), None)));
		assert_eq!(seen, Some(json!({"id": "a"})));
		let (_, _, seen) = hook_view(
			StatusCode::OK,
			Ok((json!({"id": "a"}), Some(json!({"id": "raw"})))),
		);
		assert_eq!(seen, Some(json!({"id": "raw"})));
	}

	#[test]
	fn entries_before_authentication_have_no_actor() {
		let p = unauthenticated_payload(
			&request("http://localhost/api/domain/v1/log-incoming", "POST"),
			Some(&json!({ "size": "x" })),
			&EMAIL_SENT,
			422,
			"development",
		);
		assert_eq!(p["event"], "email.sent_failed");
		assert_eq!(p["actor_type"], "user");
		for absent in ["actor_id", "user_id", "organization_id", "resource_id"] {
			assert!(p.get(absent).is_none(), "{absent}");
		}
		assert_eq!(p["metadata"], json!({}));
		assert_eq!(p["requestDetails"]["requestBody"], json!({ "size": "x" }));
	}

	/// The hook had no `server`, so only proxy headers give an IP.
	#[tokio::test]
	async fn the_ip_comes_from_proxy_headers_only() {
		use std::net::SocketAddr;

		use axum::extract::ConnectInfo;

		async fn info(forwarded: Option<&str>) -> RequestInfo {
			let mut builder = axum::http::Request::builder()
				.uri("/api/domain/v1/create")
				.header("user-agent", "t")
				.extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5000))));
			if let Some(forwarded) = forwarded {
				builder = builder.header("x-forwarded-for", forwarded);
			}
			let (mut parts, ()) = builder.body(()).unwrap().into_parts();
			RequestInfo::from_request_parts(&mut parts, &())
				.await
				.unwrap()
		}
		assert_eq!(info(None).await.ip_address, None);
		assert_eq!(
			info(Some("203.0.113.9, 198.51.100.1"))
				.await
				.ip_address
				.as_deref(),
			Some("198.51.100.1")
		);
		assert_eq!(
			info(Some("203.0.113.9")).await.ip_address.as_deref(),
			Some("203.0.113.9")
		);
	}

	#[test]
	fn log_incoming_entries() {
		let mut key_ctx = ctx();
		key_ctx.auth_type = AuthType::Apikey;
		key_ctx.api_key_id = Some("api_key_1".into());
		let p = payload(
			&EMAIL_SENT,
			&key_ctx,
			&request("http://localhost/api/domain/v1/log-incoming", "POST"),
			None,
			200,
			Some(&json!({ "id": "el_1", "trackingDomain": null })),
			"development",
		);
		assert_eq!(p["event"], "email.sent");
		assert_eq!(p["actor_type"], "api_key");
		assert_eq!(p["actor_id"], "api_key_1");
		assert_eq!(p["metadata"]["email_log_id"], "el_1");
		assert_eq!(p["requestDetails"]["endpoint"], "smtp");
		assert_eq!(p["requestDetails"]["method"], "SMTP");
	}

	#[test]
	fn nested_domain_id_is_the_resource() {
		let p = payload(
			&VERIFIED,
			&ctx(),
			&request("http://localhost/api/domain/v1/verify/x", "POST"),
			None,
			200,
			Some(&json!({ "domain": { "id": "domain_9" } })),
			"development",
		);
		assert_eq!(p["resource_id"], "domain_9");
	}
}
