//! `POST /v1/send`, `/v1/send/batch`, `/v1/resend/{id}` (all `auth`, rate
//! limited, audited) and `/v1/admin/resend/{id}` (`authAdmin`, hidden)
//! (`routes/mail/mail.routes.ts`).
//!
//! The OpenAPI request, response and parameter schemas are the TS
//! document's (TypeBox, with its descriptions, examples, patterns and
//! limits), kept verbatim in `openapi.json` next to this file and merged
//! over the `#[utoipa::path]` operations by operation id. What utoipa's
//! schema model cannot hold is rewritten to its equivalent ([`for_utoipa`]):
//! `const` → a one-value `enum`, `patternProperties` → `additionalProperties`
//! (+ `propertyNames`); TypeBox's non-standard `error` text is dropped.

pub mod admin_resend;
pub mod resend;
pub mod send_batch;
pub mod send_email;

use std::{net::IpAddr, sync::LazyLock};

use axum::{
	Json, Router,
	extract::FromRequestParts,
	http::{HeaderMap, HeaderName, HeaderValue, StatusCode, request::Parts},
	response::{IntoResponse, Response},
	routing::post,
};
use reloop_service::{
	ApiError, ApiResult,
	audit::{Outcome, RequestInfo},
	auth::keys::{extract_api_key, header},
	middleware::client_ip::{client_ip, peer_ip},
};
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::OpenApi;

use crate::{
	audit,
	auth::{MailAuth, MailAuthRejection, MailCtx},
	guards::rate_limit::{RateLimitInput, ResponseHeaders, check_rate_limit},
	pipeline::SendContext,
	state::AppState,
};

#[derive(OpenApi)]
#[openapi(paths(send_email::send_email, send_batch::send_batch, resend::resend_email))]
struct SendApi;

/// `parameters`, `requestBody` and `responses` per operation id, from the
/// TS service's `/api/mail/openapi/json`.
static TS_OPERATIONS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("openapi.json"))
		.expect("routes/send/openapi.json is a JSON object")
});

/// This module's public operations (paths relative to the prefix).
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = serde_json::to_value(SendApi::openapi()).expect("OpenAPI serializes");
	if let Some(paths) = spec["paths"].as_object_mut() {
		for item in paths.values_mut() {
			let Some(item) = item.as_object_mut() else {
				continue;
			};
			for operation in item.values_mut() {
				let ts = operation["operationId"]
					.as_str()
					.and_then(|id| TS_OPERATIONS.get(id))
					.and_then(Value::as_object);
				if let (Some(ts), Some(operation)) = (ts, operation.as_object_mut()) {
					for (key, value) in ts {
						operation.insert(key.clone(), for_utoipa(value.clone()));
					}
				}
			}
		}
	}
	serde_json::from_value(spec).expect("patched OpenAPI deserializes")
}

/// A TS (TypeBox) schema fragment in a shape utoipa deserializes without
/// losing it: see the module docs. An empty schema (`{}`, "any value",
/// `t.Unknown()`) becomes `{"type": null}`, which utoipa reads as its
/// typeless schema and writes back as `{}`.
pub fn for_utoipa(value: Value) -> Value {
	match value {
		Value::Array(items) => Value::Array(items.into_iter().map(for_utoipa).collect()),
		Value::Object(object) if object.is_empty() => serde_json::json!({ "type": null }),
		Value::Object(object) => {
			let mut out = Map::new();
			for (key, value) in object {
				match key.as_str() {
					"const" => {
						out.insert("enum".into(), Value::Array(vec![value]));
					}
					"error" if value.is_string() => {}
					"patternProperties" => {
						let Value::Object(patterns) = value else {
							continue;
						};
						for (pattern, schema) in patterns {
							out.insert("additionalProperties".into(), for_utoipa(schema));
							if pattern != "^(.*)$" {
								out.insert(
									"propertyNames".into(),
									serde_json::json!({ "type": "string", "pattern": pattern }),
								);
							}
						}
					}
					_ => {
						out.insert(key, for_utoipa(value));
					}
				}
			}
			Value::Object(out)
		}
		other => other,
	}
}

/// Routes relative to the service prefix (`/v1` group of `mailRoutes`).
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/send", post(send_email::send_email))
		.route("/v1/send/batch", post(send_batch::send_batch))
		.route("/v1/resend/{id}", post(resend::resend_email))
		.route(
			"/v1/admin/resend/{id}",
			post(admin_resend::admin_resend_email),
		)
}

/// The socket peer (`server.requestIP(request)`), for the send rate limit's
/// client IP.
pub struct PeerIp(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for PeerIp {
	type Rejection = std::convert::Infallible;

	async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
		Ok(Self(peer_ip(parts)))
	}
}

/// The audited request. In the TS hook `server` was not part of Elysia's
/// `afterResponse` context, so `clientIp` had no socket peer: the entry's
/// `ip_address` comes from the proxy headers only and is absent on a
/// direct connection (recorded in Bun). The send rate limit still uses the
/// peer ([`PeerIp`]).
pub struct AuditRequest(pub RequestInfo);

impl<S: Send + Sync> FromRequestParts<S> for AuditRequest {
	type Rejection = std::convert::Infallible;

	async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
		let Ok(mut info) = RequestInfo::from_request_parts(parts, state).await;
		info.ip_address = client_ip(&parts.headers, None).map(|ip| ip.to_string());
		Ok(Self(info))
	}
}

/// The raw request body, for a route whose OpenAPI operation has no request
/// body (utoipa documents a plain `Bytes` argument as one).
pub struct RawBody(pub axum::body::Bytes);

impl<S: Send + Sync> axum::extract::FromRequest<S> for RawBody {
	type Rejection = Response;

	async fn from_request(
		request: axum::extract::Request,
		state: &S,
	) -> Result<Self, Self::Rejection> {
		axum::body::Bytes::from_request(request, state)
			.await
			.map(Self)
			.map_err(IntoResponse::into_response)
	}
}

/// The request body as Elysia 1.4 parsed it. Nothing is parsed without a
/// body or a content type; otherwise the parser is picked by the content
/// type's 13th character, case-sensitively and with any parameters
/// (`contentType.charCodeAt(12)`): `j` JSON (`application/json`), `x` a
/// URL-encoded form (also `application/xml`), `o` an `ArrayBuffer`
/// (`application/octet-stream`; an object without own properties, so `{}`
/// here), `r` multipart (not parsed here, see the README); any other type
/// starting with `t` is read as text. `None` when nothing was parsed.
pub fn parse_body(request: &RequestInfo, bytes: &[u8]) -> ApiResult<Option<Value>> {
	let Some(content_type) = request.content_type.as_deref() else {
		return Ok(None);
	};
	if bytes.is_empty() {
		return Ok(None);
	}
	match content_type.encode_utf16().nth(12) {
		// `request.json()` skips a UTF-8 byte order mark.
		Some(0x6A) => serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
			.map(Some)
			.map_err(|_| ApiError::malformed_body()),
		Some(0x78) => Ok(Some(parse_form(bytes))),
		Some(0x6F) => Ok(Some(Value::Object(Map::new()))),
		Some(0x72) => Ok(None),
		_ if content_type.starts_with('t') => Ok(Some(Value::String(
			String::from_utf8_lossy(bytes).into_owned(),
		))),
		_ => Ok(None),
	}
}

/// A URL-encoded form as an object of strings; a repeated name becomes an
/// array of its values.
fn parse_form(bytes: &[u8]) -> Value {
	let mut fields = Map::new();
	for pair in bytes.split(|&b| b == b'&').filter(|pair| !pair.is_empty()) {
		let (name, value) = match pair.iter().position(|&b| b == b'=') {
			Some(at) => (&pair[..at], &pair[at + 1..]),
			None => (pair, &[][..]),
		};
		let (name, value) = (form_decode(name), Value::String(form_decode(value)));
		match fields.get_mut(&name) {
			Some(Value::Array(values)) => values.push(value),
			Some(existing) => *existing = Value::Array(vec![existing.take(), value]),
			None => {
				fields.insert(name, value);
			}
		}
	}
	Value::Object(fields)
}

fn form_decode(raw: &[u8]) -> String {
	let spaced: Vec<u8> = raw
		.iter()
		.map(|&b| if b == b'+' { b' ' } else { b })
		.collect();
	// `decode(x) || x`: a malformed escape or invalid UTF-8 keeps the
	// (plus-replaced) text as it was.
	let well_formed = spaced.iter().enumerate().all(|(i, &b)| {
		b != b'%'
			|| (spaced.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
				&& spaced.get(i + 2).is_some_and(u8::is_ascii_hexdigit))
	});
	let decoded: Vec<u8> = percent_encoding::percent_decode(&spaced).collect();
	match String::from_utf8(decoded) {
		Ok(text) if well_formed => text,
		_ => String::from_utf8_lossy(&spaced).into_owned(),
	}
}

/// The controller context every `auth` send route builds from the request.
/// API-key sends inject with the caller's key; session/internal sends with
/// the shared internal secret (no recoverable plaintext org key needed).
pub fn send_context(state: &AppState, auth: &MailCtx, headers: &HeaderMap) -> SendContext {
	let request_api_key = extract_api_key(headers);
	let use_internal_inject = auth.use_internal_inject();
	SendContext {
		organization_id: auth.organization_id().to_string(),
		api_key: if use_internal_inject {
			state.config.internal_secret.clone()
		} else {
			request_api_key.clone().unwrap_or_default()
		},
		api_key_id: auth.api_key_id().map(str::to_string),
		delegated_api_key_id: auth.delegated_api_key_id.clone(),
		user_id: Some(auth.user_id().to_string()).filter(|id| !id.is_empty()),
		cookie: header(headers, "cookie").map(str::to_string),
		request_api_key,
		use_internal_inject,
	}
}

/// `checkRateLimit` (runs after auth so it has the org/user IDs). The
/// headers go on the response, also on the 429.
pub async fn rate_limit(
	state: &AppState,
	auth: &MailCtx,
	headers: &HeaderMap,
	peer: Option<IpAddr>,
	cost: i64,
) -> Result<ResponseHeaders, (ApiError, ResponseHeaders)> {
	check_rate_limit(
		state,
		RateLimitInput {
			headers,
			peer_ip: peer,
			organization_id: auth.organization_id(),
			user_id: Some(auth.user_id()),
			auth_type: auth.auth_type(),
			cost,
		},
	)
	.await
	.map_err(|limited| (limited.error, limited.headers))
}

/// The response for a route's result, with `headers` set on it (`set.headers`).
pub fn respond<T: Serialize>(
	result: &Result<T, ApiError>,
	headers: &[(String, String)],
) -> Response {
	let mut response = match result {
		Ok(body) => (StatusCode::OK, Json(body)).into_response(),
		Err(error) => error.clone().into_response(),
	};
	set_headers(response.headers_mut(), headers);
	response
}

fn set_headers(target: &mut HeaderMap, headers: &[(String, String)]) {
	for (name, value) in headers {
		if let (Ok(name), Ok(value)) = (
			HeaderName::from_bytes(name.as_bytes()),
			HeaderValue::from_str(value),
		) {
			target.insert(name, value);
		}
	}
}

/// The `auth` macro's result for an audited route. A refusal is audited
/// (the TS `afterResponse` hook ran for it too) and becomes the response.
pub fn authenticated(
	state: &AppState,
	action: &str,
	auth: Result<MailAuth, MailAuthRejection>,
	request: &RequestInfo,
) -> Result<MailCtx, Response> {
	auth.map(|MailAuth(ctx)| ctx).map_err(|rejection| {
		audit::publish_rejected(state, action, &rejection, request);
		rejection.into_response()
	})
}

/// `auditLogHook({ resourceType: "email", action })` for a finished
/// request. `auth` is `None` when the body failed to parse or validate:
/// Elysia validated before `auth` resolved, so the TS entry had no
/// organization or user.
pub fn audit<T: Serialize>(
	state: &AppState,
	action: &str,
	auth: Option<&MailCtx>,
	request: &RequestInfo,
	request_body: Option<&Value>,
	result: &Result<T, ApiError>,
) {
	match result {
		Ok(body) => audit::publish(
			state,
			action,
			200,
			Outcome::Success(serde_json::to_value(body).unwrap_or(Value::Null)),
			auth.map(|auth| &auth.ctx),
			request,
			request_body,
		),
		Err(error) => audit::publish(
			state,
			action,
			error.status.as_u16(),
			Outcome::Failure(&error.body),
			auth.map(|auth| &auth.ctx),
			request,
			request_body,
		),
	}
}

#[cfg(test)]
mod tests;
