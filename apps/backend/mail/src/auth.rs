//! The mail service's `auth` macro (`middleware/auth.ts`) and
//! `lib/delegated-api-key.ts`.
//!
//! `auth` = `resolveApiKeyInternalOrSession` (API key, then internal secret,
//! then session, then OAuth; organization required), then the delegated API
//! key check. Every mail route that had `auth: true` takes [`MailAuth`]; the
//! admin resend (`authAdmin`) takes `reloop_service::auth::AuthAdmin`.
//!
//! The 401 body is exactly `{"message":"Authentication required"}`: the TS
//! macro returned `status(401, {...})` from `resolve`, which skips the
//! error plugin's `code`/`link` stamping (checked against the running TS
//! service). A delegated-key failure is thrown, so it is a full ApiError.
//!
//! Restricted-key scope for internal sends: other services (campaigns,
//! template test-send, ...) call the mail service with the internal secret,
//! which on its own means "system send" and skips the `api_key_scope`
//! check. When such a call is made on behalf of an API key, the caller
//! forwards the key's id in [`API_KEY_ID_HEADER`]; the mail service then
//! enforces that key's scope on `from` exactly as if the key had called
//! directly. Contract (mirror it in callers; Bun and Rust):
//!  - only honoured on internal-secret requests;
//!  - the key must belong to the request's organization and still be usable
//!    (not deleted, disabled or expired), otherwise 403;
//!  - no header: unchanged system send, unscoped.

use axum::{
	Json,
	extract::FromRequestParts,
	http::{StatusCode, request::Parts},
	response::{IntoResponse, Response},
};
use chrono::{NaiveDateTime, Utc};
use reloop_service::{
	ApiError,
	auth::{AuthContext, AuthType, keys::header},
};
use serde_json::json;
use sqlx::PgPool;

use crate::{errors, state::AppState};

/// The 401 body's only field.
pub const AUTHENTICATION_REQUIRED: &str = "Authentication required";

/// Header an internal caller uses to name the API key it acts for.
pub const API_KEY_ID_HEADER: &str = "x-reloop-api-key-id";

/// What the TS macro resolved: the caller plus the delegated key, if any.
#[derive(Debug, Clone)]
pub struct MailCtx {
	pub ctx: AuthContext,
	/// Internal calls only: the API key the calling service acts for,
	/// already checked to belong to the organization. Its scope applies.
	pub delegated_api_key_id: Option<String>,
}

impl MailCtx {
	/// Always set: the guard requires an organization.
	pub fn organization_id(&self) -> &str {
		self.ctx.organization_id.as_deref().unwrap_or_default()
	}

	pub fn user_id(&self) -> &str {
		&self.ctx.user_id
	}

	pub fn api_key_id(&self) -> Option<&str> {
		self.ctx.api_key_id.as_deref()
	}

	pub fn auth_type(&self) -> AuthType {
		self.ctx.auth_type
	}

	/// `authType !== "apikey"`: session/internal sends inject with the
	/// internal secret instead of the caller's key.
	pub fn use_internal_inject(&self) -> bool {
		self.ctx.auth_type != AuthType::Apikey
	}
}

/// Elysia `auth` (mail): see the module docs.
pub struct MailAuth(pub MailCtx);

/// Why the guard refused.
pub enum MailAuthRejection {
	/// `{"message":"Authentication required"}`.
	Unauthenticated,
	/// The delegated key check failed (403), or its lookup did (500).
	Error(ApiError),
}

impl IntoResponse for MailAuthRejection {
	fn into_response(self) -> Response {
		match self {
			Self::Unauthenticated => (
				StatusCode::UNAUTHORIZED,
				Json(json!({ "message": AUTHENTICATION_REQUIRED })),
			)
				.into_response(),
			Self::Error(error) => error.into_response(),
		}
	}
}

impl FromRequestParts<AppState> for MailAuth {
	type Rejection = MailAuthRejection;

	async fn from_request_parts(
		parts: &mut Parts,
		state: &AppState,
	) -> Result<Self, Self::Rejection> {
		let Some(ctx) = state
			.auth
			.auth_key_internal_or_session(&parts.headers)
			.await
		else {
			return Err(MailAuthRejection::Unauthenticated);
		};
		let Some(organization_id) = ctx.organization_id.clone() else {
			return Err(MailAuthRejection::Unauthenticated);
		};
		let delegated_api_key_id = resolve_delegated_api_key_id(
			header(&parts.headers, API_KEY_ID_HEADER),
			ctx.auth_type,
			&organization_id,
			|id| load_delegated_key(&state.db, id),
			Utc::now().naive_utc(),
		)
		.await
		.map_err(MailAuthRejection::Error)?;
		Ok(Self(MailCtx {
			ctx,
			delegated_api_key_id,
		}))
	}
}

/// The `apikey` columns the delegated check reads.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct DelegatedKeyRow {
	pub organization_id: Option<String>,
	pub enabled: bool,
	pub deleted_at: Option<NaiveDateTime>,
	pub expires_at: Option<NaiveDateTime>,
}

async fn load_delegated_key(
	db: &PgPool,
	api_key_id: String,
) -> anyhow::Result<Option<DelegatedKeyRow>> {
	Ok(sqlx::query_as(
		"SELECT organization_id, enabled, deleted_at, expires_at FROM apikey WHERE id = $1 LIMIT 1",
	)
	.bind(api_key_id)
	.fetch_optional(db)
	.await?)
}

/// `resolveDelegatedApiKeyId`: the API key id an internal request acts for,
/// after checking it belongs to `organization_id`, or `None` when there is
/// none. 403 when the header names a key the organization cannot use.
/// `load_key` is the test seam (production reads `apikey`).
pub async fn resolve_delegated_api_key_id<F, Fut>(
	header_value: Option<&str>,
	auth_type: AuthType,
	organization_id: &str,
	load_key: F,
	now: NaiveDateTime,
) -> Result<Option<String>, ApiError>
where
	F: FnOnce(String) -> Fut,
	Fut: Future<Output = anyhow::Result<Option<DelegatedKeyRow>>>,
{
	if auth_type != AuthType::Internal {
		return Ok(None);
	}
	let Some(api_key_id) = header_value
		.map(str::trim)
		.filter(|id| !id.is_empty())
		.map(str::to_string)
	else {
		return Ok(None);
	};
	let key = load_key(api_key_id.clone())
		.await
		.map_err(|e| ApiError::internal(format!("{e:#}")))?;
	let usable = key.is_some_and(|key| {
		key.organization_id.as_deref() == Some(organization_id)
			&& key.deleted_at.is_none()
			&& key.enabled
			&& key.expires_at.is_none_or(|at| at > now)
	});
	if !usable {
		return Err(errors::delegated_api_key_invalid());
	}
	Ok(Some(api_key_id))
}

/// `scopedApiKeyId`: which key's scope applies to a send. The caller's own
/// key for API-key auth, the delegated key for internal calls that named
/// one, otherwise none (session, OAuth and plain system sends are unscoped
/// by design).
pub fn scoped_api_key_id<'a>(
	use_internal_inject: bool,
	api_key_id: Option<&'a str>,
	delegated_api_key_id: Option<&'a str>,
) -> Option<&'a str> {
	if use_internal_inject {
		delegated_api_key_id
	} else {
		api_key_id
	}
}

/// Port of `test/delegated-api-key.test.ts` (the step 1b scope check half
/// is in `guards::from_address`).
#[cfg(test)]
mod tests {
	use chrono::{Duration, NaiveDate};

	use super::*;

	const ORG: &str = "org_a";
	const KEY: &str = "key_restricted";

	fn now() -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 1, 1)
			.unwrap()
			.and_hms_opt(0, 0, 0)
			.unwrap()
	}

	fn key_row() -> DelegatedKeyRow {
		DelegatedKeyRow {
			organization_id: Some(ORG.into()),
			enabled: true,
			deleted_at: None,
			expires_at: None,
		}
	}

	async fn resolve(
		header_value: Option<&str>,
		auth_type: AuthType,
		row: Option<DelegatedKeyRow>,
	) -> Result<Option<String>, ApiError> {
		resolve_delegated_api_key_id(
			header_value,
			auth_type,
			ORG,
			|_| async move { Ok(row) },
			now(),
		)
		.await
	}

	#[tokio::test]
	async fn returns_the_key_for_internal_calls() {
		assert_eq!(
			resolve(Some(KEY), AuthType::Internal, Some(key_row()))
				.await
				.unwrap()
				.as_deref(),
			Some(KEY)
		);
	}

	#[tokio::test]
	async fn ignores_the_header_on_non_internal_calls() {
		for auth_type in [AuthType::Apikey, AuthType::Session, AuthType::Oauth] {
			assert_eq!(
				resolve(Some(KEY), auth_type, Some(key_row()))
					.await
					.unwrap(),
				None
			);
		}
	}

	#[tokio::test]
	async fn no_header_is_a_plain_system_send() {
		assert_eq!(resolve(None, AuthType::Internal, None).await.unwrap(), None);
		assert_eq!(
			resolve(Some("  "), AuthType::Internal, None).await.unwrap(),
			None
		);
	}

	#[tokio::test]
	async fn rejects_unusable_keys() {
		let other_org = DelegatedKeyRow {
			organization_id: Some("org_b".into()),
			..key_row()
		};
		let disabled = DelegatedKeyRow {
			enabled: false,
			..key_row()
		};
		let deleted = DelegatedKeyRow {
			deleted_at: Some(now() - Duration::days(1)),
			..key_row()
		};
		let expired = DelegatedKeyRow {
			expires_at: Some(now()),
			..key_row()
		};
		for row in [
			None,
			Some(other_org),
			Some(disabled),
			Some(deleted),
			Some(expired),
		] {
			let error = resolve(Some(KEY), AuthType::Internal, row)
				.await
				.unwrap_err();
			assert_eq!(error.status.as_u16(), 403);
			assert_eq!(
				error.body.message,
				"API key is not allowed to send for this organization"
			);
		}
	}

	#[test]
	fn scope_key_follows_the_auth_path() {
		assert_eq!(
			scoped_api_key_id(false, Some("own"), Some("d")),
			Some("own")
		);
		assert_eq!(scoped_api_key_id(true, Some("own"), Some("d")), Some("d"));
		assert_eq!(scoped_api_key_id(true, Some("own"), None), None);
	}
}
