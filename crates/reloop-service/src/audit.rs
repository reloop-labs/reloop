//! Audit log entries: after a mutating request, a `log.created` event is
//! published (fire and forget) for the log service, in the shape the TS
//! `auditLogHook`s publish.
//!
//! Audit logs are readable by every organization member, so nothing secret
//! may reach them. Before publishing, the response metadata and the request
//! body go through, in order:
//!
//! 1. [`AuditResource::drop_response_fields`]: removed from a successful
//!    response (api-key's plaintext `key`);
//! 2. [`AuditResource::secret_fields`]: values replaced at any depth
//!    (webhook's `secret`, `rawBody`, `signature`);
//! 3. [`AuditResource::header_map_fields`]: header maps keep their names but
//!    lose their values (custom auth headers such as `X-Shopify-Access-Token`);
//! 4. [`crate::redact::redact_secrets`]: secret-named fields and Reloop API
//!    keys anywhere, as the log service does on ingest.
//!
//! The endpoint URL and user agent go through [`crate::redact::redact_text`].

use std::convert::Infallible;

use axum::{
	extract::{FromRequestParts, OriginalUri},
	http::request::Parts,
};
use serde_json::{Map, Value, json};

use crate::{
	auth::{AuthContext, AuthType, keys::header},
	bus::{Bus, events},
	error::ApiErrorBody,
	middleware::client_ip::client_ip_from_parts,
	redact::{REDACTED, redact_secrets, redact_text},
};

/// What a service audits and how its payloads are cleaned.
#[derive(Debug, Clone, Copy)]
pub struct AuditResource {
	/// `resource_type` and the event prefix: `api_key` → `api_key.created`.
	pub resource_type: &'static str,
	/// In the rate-limit message: "Rate limit exceeded during API key created".
	pub label: &'static str,
	/// `service`: `api-key`, `webhook`.
	pub service: &'static str,
	/// Resource ids start with this (`api_key_`, `wh_`). Without an id in the
	/// response, the first `/<prefix><alphanumerics>` in the URL is used.
	pub id_prefix: &'static str,
	/// Top-level fields removed from a successful response.
	pub drop_response_fields: &'static [&'static str],
	/// Fields (exact name, any depth) whose value is replaced.
	pub secret_fields: &'static [&'static str],
	/// Fields holding a header map: names kept, values replaced.
	pub header_map_fields: &'static [&'static str],
}

/// What the audit entry records about the HTTP request.
#[derive(Debug, Clone)]
pub struct RequestInfo {
	pub method: String,
	/// The full request URL as the client sent it, like `request.url` in
	/// Bun: with the `/api/<service>` prefix that nesting strips from
	/// `parts.uri`.
	pub url: String,
	pub user_agent: Option<String>,
	pub ip_address: Option<String>,
	/// Not audited; decides how the body is parsed.
	pub content_type: Option<String>,
}

impl<S: Send + Sync> FromRequestParts<S> for RequestInfo {
	type Rejection = Infallible;

	async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
		let headers = &parts.headers;
		let host = header(headers, "host").unwrap_or("localhost");
		let uri = parts
			.extensions
			.get::<OriginalUri>()
			.map_or(&parts.uri, |original| &original.0);
		let path = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");
		// The shared policy: the proxy's `x-forwarded-for` entry, never the
		// client-written ones, then the socket peer.
		let ip_address = client_ip_from_parts(parts).map(|ip| ip.to_string());
		Ok(Self {
			method: parts.method.to_string(),
			url: format!("http://{host}{path}"),
			user_agent: header(headers, "user-agent").map(str::to_string),
			ip_address,
			content_type: header(headers, "content-type").map(str::to_string),
		})
	}
}

/// How the request ended.
pub enum Outcome<'a> {
	/// The response body, as JSON.
	Success(Value),
	Failure(&'a ApiErrorBody),
}

pub struct AuditEntry<'a> {
	pub resource: &'a AuditResource,
	/// `created`, `updated`, `deleted`, `rotated`, `enabled`, `disabled`, ...
	pub action: &'a str,
	pub success_status: u16,
	pub status: u16,
	pub outcome: Outcome<'a>,
	pub ctx: &'a AuthContext,
	pub request: &'a RequestInfo,
	/// The parsed JSON body, when it was an object.
	pub request_body: Option<&'a Value>,
	/// `production` or `development`.
	pub environment: &'a str,
}

/// Inserts `value` unless it is `None`: log consumers expect absent fields
/// to be omitted, not null.
fn put(map: &mut Map<String, Value>, key: &str, value: Option<impl Into<Value>>) {
	if let Some(value) = value {
		map.insert(key.to_string(), value.into());
	}
}

/// Steps 2-4 of the module docs on `value`.
pub fn redact(resource: &AuditResource, mut value: Value) -> Value {
	redact_resource_fields(resource, &mut value);
	redact_secrets(value)
}

fn redact_resource_fields(resource: &AuditResource, value: &mut Value) {
	match value {
		Value::Array(items) => items
			.iter_mut()
			.for_each(|item| redact_resource_fields(resource, item)),
		Value::Object(map) => {
			for (key, item) in map.iter_mut() {
				if resource.secret_fields.contains(&key.as_str()) {
					*item = Value::String(REDACTED.into());
				} else if resource.header_map_fields.contains(&key.as_str())
					&& let Value::Object(headers) = item
				{
					headers
						.values_mut()
						.for_each(|v| *v = Value::String(REDACTED.into()));
				} else {
					redact_resource_fields(resource, item);
				}
			}
		}
		_ => {}
	}
}

/// The first `/<prefix><alphanumerics>` in `url`, without the slash.
fn id_in_url<'u>(url: &'u str, prefix: &str) -> Option<&'u str> {
	let needle = format!("/{prefix}");
	let mut from = 0;
	while let Some(found) = url[from..].find(&needle) {
		let start = from + found + 1;
		let rest = &url[start + prefix.len()..];
		let run = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
		if run > 0 {
			return Some(&url[start..start + prefix.len() + run]);
		}
		from = start;
	}
	None
}

/// The `log.created` payload.
pub fn payload(entry: &AuditEntry) -> Value {
	let resource = entry.resource;
	let action = entry.action;
	let status = entry.status;
	let is_success = status == entry.success_status || (200..300).contains(&status);
	let resource_type = resource.resource_type;

	let mut level = "info";
	let mut event = format!("{resource_type}.{action}");
	let mut resource_id: Option<String> = None;
	let metadata = match (&entry.outcome, is_success) {
		(Outcome::Success(Value::Object(response)), true) => {
			resource_id = response
				.get("id")
				.and_then(Value::as_str)
				.map(str::to_string);
			let mut safe = response.clone();
			// `shift_remove` keeps the other fields in response order, like
			// TS `{ key, ...rest }`.
			for field in resource.drop_response_fields {
				safe.shift_remove(*field);
			}
			redact(resource, Value::Object(safe))
		}
		(_, true) => json!({ "status": status }),
		(_, false) if status == 429 => {
			level = "warn";
			event = format!("{resource_type}.{action}_rate_limited");
			json!({ "message": format!("Rate limit exceeded during {} {action}", resource.label) })
		}
		(outcome, false) => {
			level = "error";
			event = format!("{resource_type}.{action}_failed");
			let mut metadata = Map::new();
			if let Outcome::Failure(error) = outcome {
				metadata.insert("error".into(), error.message.clone().into());
				put(&mut metadata, "why", error.why.clone());
				put(&mut metadata, "fix", error.fix.clone());
				metadata.insert("link".into(), error.link.clone().into());
			}
			redact(resource, Value::Object(metadata))
		}
	};

	let request = entry.request;
	let url = redact_text(&request.url).into_owned();
	let user_agent = request
		.user_agent
		.as_deref()
		.map(|ua| redact_text(ua).into_owned());
	let resource_id =
		resource_id.or_else(|| id_in_url(&url, resource.id_prefix).map(str::to_string));

	let ctx = entry.ctx;
	let is_api_key = ctx.auth_type == AuthType::Apikey || ctx.api_key_id.is_some();
	let (actor_type, actor_id) = if is_api_key {
		("api_key", ctx.api_key_id.clone())
	} else {
		("user", Some(ctx.user_id.clone()))
	};

	let mut details = Map::new();
	details.insert("endpoint".into(), url.into());
	details.insert("method".into(), request.method.clone().into());
	put(&mut details, "userAgent", user_agent.clone());
	put(&mut details, "ipAddress", request.ip_address.clone());
	details.insert("statusCode".into(), status.into());
	details.insert(
		"requestBody".into(),
		entry
			.request_body
			.filter(|body| body.is_object())
			.map(|body| redact(resource, body.clone()))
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
	payload.insert("service".into(), resource.service.into());
	payload.insert("action".into(), action.into());
	put(&mut payload, "ip_address", request.ip_address.clone());
	put(&mut payload, "user_agent", user_agent);
	payload.insert("environment".into(), entry.environment.into());
	payload.insert("metadata".into(), metadata);
	payload.insert("requestDetails".into(), Value::Object(details));
	Value::Object(payload)
}

/// Publishes in the background; a failure is only logged.
pub fn publish(bus: &Bus, entry: &AuditEntry) {
	let payload = payload(entry);
	let bus = bus.clone();
	tokio::spawn(async move {
		if let Err(error) = bus.publish(events::LOG_CREATED, &payload).await {
			tracing::error!(error = %format!("{error:#}"), "Audit log publish failed");
		}
	});
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::ApiError;

	const API_KEY: AuditResource = AuditResource {
		resource_type: "api_key",
		label: "API key",
		service: "api-key",
		id_prefix: "api_key_",
		drop_response_fields: &["key"],
		secret_fields: &[],
		header_map_fields: &[],
	};

	const WEBHOOK: AuditResource = AuditResource {
		resource_type: "webhook",
		label: "webhook",
		service: "webhook",
		id_prefix: "wh_",
		drop_response_fields: &[],
		secret_fields: &["secret", "rawBody", "signature"],
		header_map_fields: &["customHeaders", "headers", "requestHeaders"],
	};

	fn ctx(auth_type: AuthType, api_key_id: Option<&str>) -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type,
			api_key_id: api_key_id.map(Into::into),
		}
	}

	fn request(url: &str) -> RequestInfo {
		RequestInfo {
			method: "POST".into(),
			url: url.into(),
			user_agent: Some("test-agent".into()),
			ip_address: None,
			content_type: None,
		}
	}

	#[test]
	fn success_never_logs_the_plaintext_key() {
		let ctx = ctx(AuthType::Session, None);
		let request = request("http://localhost/api/api-key/v1");
		let body = json!({"name": "k"});
		let entry = AuditEntry {
			resource: &API_KEY,
			action: "created",
			success_status: 201,
			status: 201,
			outcome: Outcome::Success(json!({
				"id": "api_key_abc",
				"key": "rl_prod_SECRET",
				"name": "k",
				"object": "api_key",
			})),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		};
		let payload = payload(&entry);
		assert!(!payload.to_string().contains("rl_prod_SECRET"));
		assert_eq!(payload["event"], "api_key.created");
		assert_eq!(payload["level"], "info");
		assert_eq!(payload["resource_id"], "api_key_abc");
		assert_eq!(payload["actor_type"], "user");
		assert_eq!(payload["actor_id"], "user_1");
		assert_eq!(payload["service"], "api-key");
		// Insertion order survives (serde_json `preserve_order`).
		assert_eq!(
			payload["metadata"].to_string(),
			r#"{"id":"api_key_abc","name":"k","object":"api_key"}"#
		);
		assert_eq!(payload["requestDetails"]["statusCode"], 201);
		assert_eq!(payload["requestDetails"]["requestBody"], body);
		assert_eq!(payload["requestDetails"]["userAgent"], "test-agent");
		assert!(payload.get("ip_address").is_none());
		assert!(payload["requestDetails"].get("ipAddress").is_none());
		assert!(payload.get("trace_id").is_none());
	}

	#[test]
	fn failures_keep_why_and_fix_and_take_the_id_from_the_url() {
		let ctx = ctx(AuthType::Apikey, Some("api_key_actor"));
		let request = request("http://localhost/api/api-key/v1/rotate/api_key_target1");
		let error = ApiError::new(404, "API key not found").why("w").fix("f");
		let entry = AuditEntry {
			resource: &API_KEY,
			action: "rotated",
			success_status: 200,
			status: 404,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: None,
			environment: "production",
		};
		let payload = payload(&entry);
		assert_eq!(payload["event"], "api_key.rotated_failed");
		assert_eq!(payload["level"], "error");
		assert_eq!(payload["actor_type"], "api_key");
		assert_eq!(payload["actor_id"], "api_key_actor");
		assert_eq!(payload["resource_id"], "api_key_target1");
		assert_eq!(payload["metadata"]["error"], "API key not found");
		assert_eq!(payload["metadata"]["why"], "w");
		assert_eq!(payload["metadata"]["fix"], "f");
		assert_eq!(payload["requestDetails"]["requestBody"], Value::Null);
		assert_eq!(payload["environment"], "production");
	}

	#[test]
	fn rate_limited_requests_are_warnings() {
		let ctx = ctx(AuthType::Session, None);
		let request = request("http://localhost/api/webhook/v1");
		let error = ApiError::new(429, "Too many requests");
		for (resource, message) in [
			(&API_KEY, "Rate limit exceeded during API key created"),
			(&WEBHOOK, "Rate limit exceeded during webhook created"),
		] {
			let payload = payload(&AuditEntry {
				resource,
				action: "created",
				success_status: 201,
				status: 429,
				outcome: Outcome::Failure(&error.body),
				ctx: &ctx,
				request: &request,
				request_body: None,
				environment: "development",
			});
			assert_eq!(
				payload["event"],
				format!("{}.created_rate_limited", resource.resource_type)
			);
			assert_eq!(payload["level"], "warn");
			assert_eq!(payload["metadata"], json!({ "message": message }));
		}
	}

	/// The cases of the TS `redactAuditPayload`, plus the generic pass.
	#[test]
	fn webhook_secrets_and_custom_header_values_never_leave() {
		let ctx = ctx(AuthType::Session, None);
		let request =
			request("http://localhost/api/webhook/v1/wh_abc123?debug=rl_prod_AbCdEfGhIjKlMnOpQrSt");
		let body = json!({
			"url": "https://example.com/hook",
			"secret": "whsec_body",
			"customHeaders": {"X-Shopify-Access-Token": "shpat_1", "X-Env": "prod"},
			"nested": [{"rawBody": "{...}", "signature": "t=1,v1=ab", "token": "t"}],
		});
		let payload = payload(&AuditEntry {
			resource: &WEBHOOK,
			action: "updated",
			success_status: 200,
			status: 200,
			outcome: Outcome::Success(json!({
				"id": "wh_abc123",
				"secret": "whsec_response",
				"customHeaders": {"Authorization": "Bearer x"},
				"requestHeaders": "not a map",
			})),
			ctx: &ctx,
			request: &request,
			request_body: Some(&body),
			environment: "development",
		});
		let raw = payload.to_string();
		for leaked in ["whsec_", "shpat_1", "Bearer x", "t=1,v1=ab", "rl_prod_AbCd"] {
			assert!(!raw.contains(leaked), "{leaked} in {raw}");
		}
		assert_eq!(
			payload["metadata"],
			json!({
				"id": "wh_abc123",
				"secret": REDACTED,
				"customHeaders": {"Authorization": REDACTED},
				"requestHeaders": "not a map",
			})
		);
		assert_eq!(
			payload["requestDetails"]["requestBody"],
			json!({
				"url": "https://example.com/hook",
				"secret": REDACTED,
				"customHeaders": {"X-Shopify-Access-Token": REDACTED, "X-Env": REDACTED},
				"nested": [{"rawBody": REDACTED, "signature": REDACTED, "token": REDACTED}],
			})
		);
		assert_eq!(payload["resource_id"], "wh_abc123");
		assert_eq!(
			payload["requestDetails"]["endpoint"],
			format!("http://localhost/api/webhook/v1/wh_abc123?debug={REDACTED}")
		);
	}

	#[test]
	fn ids_in_urls() {
		assert_eq!(
			id_in_url("http://h/api/webhook/v1/wh_1a", "wh_"),
			Some("wh_1a")
		);
		assert_eq!(id_in_url("http://h/x/wh_/wh_b2/c", "wh_"), Some("wh_b2"));
		assert_eq!(id_in_url("http://h/x/wh_-/y", "wh_"), None);
		assert_eq!(id_in_url("http://h/api/api-key/v1", "api_key_"), None);
	}

	async fn ip_of(pairs: &[(&str, &str)], peer: Option<&str>) -> Option<String> {
		let mut builder = axum::http::Request::builder().uri("/api/api-key/v1");
		for (name, value) in pairs {
			builder = builder.header(*name, *value);
		}
		let (mut parts, ()) = builder.body(()).unwrap().into_parts();
		if let Some(peer) = peer {
			let addr: std::net::SocketAddr = peer.parse().unwrap();
			parts.extensions.insert(axum::extract::ConnectInfo(addr));
		}
		let Ok(info) = RequestInfo::from_request_parts(&mut parts, &()).await;
		info.ip_address
	}

	#[tokio::test]
	async fn ip_address_ignores_client_written_headers() {
		// The client forged the left-most entry; the proxy appended the real one.
		assert_eq!(
			ip_of(
				&[
					("x-forwarded-for", "6.6.6.6, 203.0.113.7"),
					("x-real-ip", "7.7.7.7"),
					("cf-connecting-ip", "8.8.8.8"),
				],
				Some("10.0.0.9:5000"),
			)
			.await
			.as_deref(),
			Some("203.0.113.7")
		);
		// Without a proxy header, forged headers lose to the socket peer.
		assert_eq!(
			ip_of(
				&[("x-real-ip", "7.7.7.7"), ("cf-connecting-ip", "8.8.8.8")],
				Some("10.0.0.9:5000"),
			)
			.await
			.as_deref(),
			Some("10.0.0.9")
		);
		assert_eq!(ip_of(&[("x-real-ip", "7.7.7.7")], None).await, None);
	}
}
