//! `/v1/*`: API key management. Every endpoint requires `Auth` (session, API
//! key or OAuth with an active organization) and refuses restricted keys.
//!
//! Each handler follows the same steps, through [`Call`]:
//! 1. parse and validate the input (`validate.rs`);
//! 2. [`Call::authorize`]: the restricted-key check, then the per-route
//!    management limit, so neither an invalid request nor a refused key
//!    uses up the limit;
//! 3. call `credential` / `db` / `scope`;
//! 4. [`Call::respond`] or [`Call::respond_audited`], which add the limit
//!    headers and, for changes, publish an audit entry.

pub mod create;
pub mod delete;
pub mod disable;
pub mod enable;
pub mod get;
pub mod list;
pub mod rotate;
pub mod update;

use axum::{
	Json,
	http::{HeaderName, HeaderValue, StatusCode},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthContext,
	bus::Bus,
	cache::RedisCache,
	middleware::route_limit::{RouteLimit, check_route_limit},
};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::{
	app::AppState,
	audit::{self, AuditEntry, Outcome, RequestInfo},
	credential::{Credential, KeyWithSecret},
	db,
	models::{ApiKeyResponse, ApiKeyWithCreator, ApiKeyWithKeyResponse},
	scope,
};

/// Management limits per caller in an organization, per 60 s window.
const fn limit(namespace: &'static str, max: i64) -> RouteLimit {
	RouteLimit {
		namespace,
		max,
		window_seconds: 60,
	}
}

pub const CREATE_LIMIT: RouteLimit = limit("create", 10);
pub const UPDATE_LIMIT: RouteLimit = limit("update", 30);
pub const DELETE_LIMIT: RouteLimit = limit("delete", 20);
pub const ROTATE_LIMIT: RouteLimit = limit("rotate", 20);
pub const ENABLE_LIMIT: RouteLimit = limit("enable", 30);
pub const DISABLE_LIMIT: RouteLimit = limit("disable", 30);

/// The Redis bucket for `limit`, one organization and one caller. Buckets
/// are per caller so that one member, or one leaked or restricted key,
/// cannot use up the organization's budget and lock admins out of
/// disabling or deleting keys during an incident.
pub fn limit_key(limit: &RouteLimit, organization_id: &str, actor: &str) -> String {
	format!(
		"rate-limit:mgmt:{}:{organization_id}:{actor}",
		limit.namespace
	)
}

/// Who is calling, for [`limit_key`]: `key:<apiKeyId>` for API keys and
/// `user:<userId>` for sessions and OAuth.
pub fn actor(ctx: &AuthContext) -> String {
	match ctx.api_key_id.as_deref() {
		Some(api_key_id) => format!("key:{api_key_id}"),
		None => format!("user:{}", ctx.user_id),
	}
}

/// One management request: its caller, the limit headers to send, and what
/// the audit entry needs.
pub struct Call<'a> {
	state: &'a AppState,
	ctx: &'a AuthContext,
	request: RequestInfo,
	limit_headers: Vec<(&'static str, String)>,
	/// The parsed JSON body, recorded in the audit entry.
	body: Option<Value>,
}

impl<'a> Call<'a> {
	pub fn new(state: &'a AppState, ctx: &'a AuthContext, request: RequestInfo) -> Self {
		Self {
			state,
			ctx,
			request,
			limit_headers: Vec::new(),
			body: None,
		}
	}

	/// `Auth` guarantees an organization.
	pub fn organization_id(&self) -> &'a str {
		self.ctx.organization_id.as_deref().unwrap_or_default()
	}

	pub fn credential(&self) -> Credential<'a, RedisCache, Bus> {
		Credential {
			db: &self.state.db,
			cache: &self.state.credential_cache,
			bus: &self.state.bus,
		}
	}

	/// The request body as JSON. Malformed JSON is a 400; a body that is not
	/// JSON (another content type, or none) is `None` and fails validation.
	pub fn json_body(&mut self, bytes: &[u8]) -> ApiResult<Option<Value>> {
		let declared_json = match self.request.content_type.as_deref() {
			Some(content_type) => content_type.to_ascii_lowercase().contains("json"),
			None => !bytes.is_empty(),
		};
		if !declared_json {
			return Ok(None);
		}
		let value: Value = serde_json::from_slice(bytes).map_err(|_| ApiError::malformed_body())?;
		self.body = Some(value.clone());
		Ok(Some(value))
	}

	/// Refuses restricted API keys (403), then counts the request against
	/// `limit` (429 when over). Reads pass no limit.
	pub async fn authorize(&mut self, limit: Option<&RouteLimit>) -> ApiResult<()> {
		scope::assert_can_manage_api_keys(&self.state.db, self.ctx).await?;
		match limit {
			Some(limit) => self.check_limit(limit).await,
			None => Ok(()),
		}
	}

	async fn check_limit(&mut self, limit: &RouteLimit) -> ApiResult<()> {
		let key = limit_key(limit, self.organization_id(), &actor(self.ctx));
		let outcome = check_route_limit(&self.state.redis, &key, limit).await;
		self.limit_headers = outcome.headers(limit);
		if outcome.limited {
			return Err(outcome.error(limit));
		}
		Ok(())
	}

	/// The response for a read.
	pub fn respond<T: Serialize>(self, success: StatusCode, result: ApiResult<T>) -> Response {
		self.build_response(success, None, result)
	}

	/// The response for a change, publishing an audit entry for `action`
	/// (`created`, `updated`, ...) whether it succeeded or not.
	pub fn respond_audited<T: Serialize>(
		self,
		success: StatusCode,
		action: &'static str,
		result: ApiResult<T>,
	) -> Response {
		self.build_response(success, Some(action), result)
	}

	fn build_response<T: Serialize>(
		self,
		success: StatusCode,
		action: Option<&'static str>,
		result: ApiResult<T>,
	) -> Response {
		let mut response = match result {
			Ok(value) => {
				if let Some(action) = action {
					let json = serde_json::to_value(&value).unwrap_or(Value::Null);
					self.audit(action, success, success, Outcome::Success(json));
				}
				(success, Json(value)).into_response()
			}
			Err(error) => {
				if let Some(action) = action {
					self.audit(action, success, error.status, Outcome::Failure(&error.body));
				}
				error.into_response()
			}
		};
		let headers = response.headers_mut();
		for (name, value) in self.limit_headers {
			if let Ok(value) = HeaderValue::from_str(&value) {
				headers.insert(HeaderName::from_static(name), value);
			}
		}
		response
	}

	fn audit(
		&self,
		action: &'static str,
		success: StatusCode,
		status: StatusCode,
		outcome: Outcome,
	) {
		audit::publish(
			&self.state.bus,
			&AuditEntry {
				resource: &audit::RESOURCE,
				action,
				success_status: success.as_u16(),
				status: status.as_u16(),
				outcome,
				ctx: self.ctx,
				request: &self.request,
				request_body: self.body.as_ref(),
				environment: self.state.config.environment(),
			},
		);
	}
}

/// A key's response body, with its current restrictions.
pub async fn key_response(
	db: &PgPool,
	key: &ApiKeyWithCreator,
	event: &'static str,
) -> ApiResult<ApiKeyResponse> {
	let scope = db::load_scope_view(db, &key.row.id)
		.await
		.map_err(ApiError::internal)?;
	Ok(ApiKeyResponse::from_joined(key, event, scope))
}

/// The create / rotate response body: the only one with the plaintext key.
/// Built from what the change read before committing, so it cannot fail.
pub fn key_with_secret_response(key: KeyWithSecret, event: &'static str) -> ApiKeyWithKeyResponse {
	ApiKeyWithKeyResponse::new(&key.row, key.plaintext_key, event, key.scope)
}
