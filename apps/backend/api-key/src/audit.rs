//! Audit log entries for API key changes.
//!
//! After each mutating request a `log.created` event is published (fire and
//! forget) for the log service. Create and rotate responses carry the
//! plaintext secret in `key`; it is stripped from the metadata, since org
//! members can read the audit log.

use std::{convert::Infallible, sync::LazyLock};

use axum::{
	extract::{FromRequestParts, OriginalUri},
	http::request::Parts,
};
use regex::Regex;
use reloop_service::{
	auth::{AuthContext, AuthType, keys::header},
	bus::{Bus, events},
	error::ApiErrorBody,
	middleware::client_ip::client_ip_from_parts,
};
use serde_json::{Map, Value, json};

const RESOURCE_TYPE: &str = "api_key";
const SERVICE: &str = "api-key";

static API_KEY_ID_IN_URL: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"/api_key_[a-zA-Z0-9]+").unwrap());

/// What the audit entry records about the HTTP request.
#[derive(Debug, Clone)]
pub struct RequestInfo {
	pub method: String,
	/// The full request URL as the client sent it, like `request.url` in
	/// Bun: with the `/api/api-key` prefix that nesting strips from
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
	/// `created`, `updated`, `deleted`, `rotated`, `enabled`, `disabled`.
	pub action: &'static str,
	pub success_status: u16,
	pub status: u16,
	pub outcome: Outcome<'a>,
	pub ctx: &'a AuthContext,
	pub request: &'a RequestInfo,
	/// The parsed JSON body, when it was an object.
	pub request_body: Option<&'a Value>,
	/// `production` or `development`.
	pub environment: &'static str,
}

/// Inserts `value` unless it is `None`: log consumers expect absent fields
/// to be omitted, not null.
fn put(map: &mut Map<String, Value>, key: &str, value: Option<impl Into<Value>>) {
	if let Some(value) = value {
		map.insert(key.to_string(), value.into());
	}
}

/// The `log.created` payload.
pub fn payload(entry: &AuditEntry) -> Value {
	let action = entry.action;
	let status = entry.status;
	let is_success = status == entry.success_status || (200..300).contains(&status);

	let mut level = "info";
	let mut event = format!("api_key.{action}");
	let mut resource_id: Option<String> = None;
	let metadata = match (&entry.outcome, is_success) {
		(Outcome::Success(Value::Object(response)), true) => {
			resource_id = response
				.get("id")
				.and_then(Value::as_str)
				.map(str::to_string);
			let mut safe = response.clone();
			// The plaintext secret must never reach the audit log. `shift_remove`
			// keeps the other fields in response order, like TS `{ key, ...rest }`.
			safe.shift_remove("key");
			Value::Object(safe)
		}
		(_, true) => json!({ "status": status }),
		(_, false) if status == 429 => {
			level = "warn";
			event = format!("api_key.{action}_rate_limited");
			json!({ "message": format!("Rate limit exceeded during API key {action}") })
		}
		(outcome, false) => {
			level = "error";
			event = format!("api_key.{action}_failed");
			let mut metadata = Map::new();
			if let Outcome::Failure(error) = outcome {
				metadata.insert("error".into(), error.message.clone().into());
				put(&mut metadata, "why", error.why.clone());
				put(&mut metadata, "fix", error.fix.clone());
				metadata.insert("link".into(), error.link.clone().into());
			}
			Value::Object(metadata)
		}
	};

	let resource_id = resource_id.or_else(|| {
		API_KEY_ID_IN_URL
			.find(&entry.request.url)
			.map(|m| m.as_str().trim_start_matches('/').to_string())
	});

	let ctx = entry.ctx;
	let is_api_key = ctx.auth_type == AuthType::Apikey || ctx.api_key_id.is_some();
	let (actor_type, actor_id) = if is_api_key {
		("api_key", ctx.api_key_id.clone())
	} else {
		("user", Some(ctx.user_id.clone()))
	};

	let request = entry.request;
	let mut details = Map::new();
	details.insert("endpoint".into(), request.url.clone().into());
	details.insert("method".into(), request.method.clone().into());
	put(&mut details, "userAgent", request.user_agent.clone());
	put(&mut details, "ipAddress", request.ip_address.clone());
	details.insert("statusCode".into(), status.into());
	details.insert(
		"requestBody".into(),
		entry
			.request_body
			.filter(|body| body.is_object())
			.cloned()
			.unwrap_or(Value::Null),
	);

	let mut payload = Map::new();
	payload.insert("event".into(), event.into());
	payload.insert("level".into(), level.into());
	payload.insert("actor_type".into(), actor_type.into());
	put(&mut payload, "actor_id", actor_id);
	put(&mut payload, "organization_id", ctx.organization_id.clone());
	payload.insert("user_id".into(), ctx.user_id.clone().into());
	payload.insert("resource_type".into(), RESOURCE_TYPE.into());
	put(&mut payload, "resource_id", resource_id);
	payload.insert("service".into(), SERVICE.into());
	payload.insert("action".into(), action.into());
	put(&mut payload, "ip_address", request.ip_address.clone());
	put(&mut payload, "user_agent", request.user_agent.clone());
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
	use reloop_service::ApiError;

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
		assert_eq!(
			payload["metadata"],
			json!({"id": "api_key_abc", "name": "k", "object": "api_key"})
		);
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

	#[test]
	fn rate_limited_requests_are_warnings() {
		let ctx = ctx(AuthType::Session, None);
		let request = request("http://localhost/api/api-key/v1");
		let error = ApiError::new(429, "Too many requests");
		let payload = payload(&AuditEntry {
			action: "created",
			success_status: 201,
			status: 429,
			outcome: Outcome::Failure(&error.body),
			ctx: &ctx,
			request: &request,
			request_body: None,
			environment: "development",
		});
		assert_eq!(payload["event"], "api_key.created_rate_limited");
		assert_eq!(payload["level"], "warn");
		assert_eq!(
			payload["metadata"],
			json!({"message": "Rate limit exceeded during API key created"})
		);
	}
}
