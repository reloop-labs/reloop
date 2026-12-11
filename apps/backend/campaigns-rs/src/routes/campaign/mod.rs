//! `/v1/*`: broadcast campaigns. Every endpoint requires `Auth` (session, API
//! key or OAuth with an active organization).
//!
//! Each handler follows the same steps, through [`Call`]:
//! 1. parse and validate the input (`validate.rs`);
//! 2. load the caller's API key scope (`scope.rs`) and the campaign through
//!    [`require_campaign`], which hides out-of-scope campaigns (404);
//! 3. check the status, then change it with a guarded statement (`db.rs`)
//!    and hand the send engine what it needs ([`engine`] calls below);
//! 4. [`Call::respond`] or [`Call::respond_audited`].

pub mod cancel;
pub mod create;
pub mod delete;
pub mod duplicate;
pub mod get;
pub mod list;
pub mod recipients;
pub mod resume;
pub mod schedule;
pub mod send;
pub mod test_send;
pub mod unschedule;
pub mod update;

use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use reloop_service::{ApiError, ApiResult, auth::AuthContext};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::{
	audit::{self, AuditEntry, Outcome, RequestInfo},
	db, engine, errors,
	models::{CampaignResponse, CampaignRow},
	scope::{self, CampaignScope},
	state::AppState,
	validate,
};

/// One request: its caller and what the audit entry needs.
pub struct Call<'a> {
	state: &'a AppState,
	ctx: &'a AuthContext,
	request: RequestInfo,
	/// The parsed JSON body, recorded (redacted) in the audit entry.
	body: Option<Value>,
}

impl<'a> Call<'a> {
	pub fn new(state: &'a AppState, ctx: &'a AuthContext, request: RequestInfo) -> Self {
		Self {
			state,
			ctx,
			request,
			body: None,
		}
	}

	/// `Auth` guarantees an organization.
	pub fn organization_id(&self) -> &'a str {
		self.ctx.organization_id.as_deref().unwrap_or_default()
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

	/// The response for a read.
	pub fn respond<T: Serialize>(self, result: ApiResult<T>) -> Response {
		self.build_response(None, result)
	}

	/// The response for a change, publishing an audit entry for `action`
	/// (`created`, `sent`, ...) whether it succeeded or not.
	pub fn respond_audited<T: Serialize>(
		self,
		action: &'static str,
		result: ApiResult<T>,
	) -> Response {
		self.build_response(Some(action), result)
	}

	fn build_response<T: Serialize>(
		self,
		action: Option<&'static str>,
		result: ApiResult<T>,
	) -> Response {
		match result {
			Ok(value) => {
				if let Some(action) = action {
					let json = serde_json::to_value(&value).unwrap_or(Value::Null);
					self.audit(action, StatusCode::OK, Outcome::Success(json));
				}
				(StatusCode::OK, Json(value)).into_response()
			}
			Err(error) => {
				if let Some(action) = action {
					self.audit(action, error.status, Outcome::Failure(&error.body));
				}
				error.into_response()
			}
		}
	}

	fn audit(&self, action: &'static str, status: StatusCode, outcome: Outcome) {
		audit::publish(
			&self.state.bus,
			&AuditEntry {
				resource: &audit::RESOURCE,
				action,
				success_status: StatusCode::OK.as_u16(),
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

/// The caller's scope, as every handler needs it.
pub async fn caller_scope(state: &AppState, ctx: &AuthContext) -> ApiResult<CampaignScope> {
	scope::load(&state.db, ctx).await
}

/// `requireCampaign`: a live campaign of the organization. A restricted API
/// key only sees campaigns whose from address is inside its scope; others
/// look like they don't exist (404). Validates the path id first.
pub async fn require_campaign(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	scope: &CampaignScope,
) -> ApiResult<CampaignRow> {
	validate::campaign_id(id)?;
	let row = db::find_campaign(db, id, organization_id)
		.await
		.map_err(ApiError::internal)?;
	match row {
		Some(row) if scope.allows_address(&row.from_email) => Ok(row),
		_ => Err(errors::not_found(id)),
	}
}

/// `templateNameFor`: org-scoped, so another organization's template name
/// never leaks.
pub async fn template_name_for(
	db: &PgPool,
	template_id: Option<&str>,
	organization_id: &str,
) -> ApiResult<Option<String>> {
	match template_id.filter(|id| !id.is_empty()) {
		None => Ok(None),
		Some(id) => db::template_name(db, id, organization_id)
			.await
			.map_err(ApiError::internal),
	}
}

/// A campaign may only reference a template of its own organization.
pub async fn assert_template_in_org(
	db: &PgPool,
	template_id: Option<&str>,
	organization_id: &str,
) -> ApiResult<()> {
	let Some(id) = template_id.filter(|id| !id.is_empty()) else {
		return Ok(());
	};
	match template_name_for(db, Some(id), organization_id).await? {
		Some(_) => Ok(()),
		None => Err(errors::template_not_found(id)),
	}
}

/// The domain part of a from address: after the last `@`, trimmed and
/// lowercased. (TS took the text after the *first* `@`, so
/// `a@x.test@y.test` was checked against `x.test`; the scope check and mail
/// read the last one.)
pub fn from_domain(from_email: &str) -> Option<String> {
	let (_, domain) = from_email.rsplit_once('@')?;
	let domain = domain.trim().to_lowercase();
	(!domain.is_empty()).then_some(domain)
}

/// `assertVerifiedFromDomain`: the from address is on a live domain of the
/// organization that is not blocked, suspended or failed.
pub async fn assert_verified_from_domain(
	db: &PgPool,
	organization_id: &str,
	from_email: &str,
) -> ApiResult<()> {
	let Some(domain) = from_domain(from_email) else {
		return Err(errors::from_required());
	};
	let row = db::sending_domain(db, organization_id, &domain)
		.await
		.map_err(ApiError::internal)?;
	match row {
		Some(row) if row.blocked => Err(errors::domain_blocked(
			&domain,
			row.blocked_message.as_deref(),
		)),
		Some(row) if row.status != "suspended" && row.status != "failed" => Ok(()),
		_ => Err(errors::unverified_domain(&domain)),
	}
}

/// The response body for `row`, with its template's name.
pub async fn campaign_response(
	db: &PgPool,
	row: &CampaignRow,
	organization_id: &str,
) -> ApiResult<CampaignResponse> {
	let name = template_name_for(db, row.template_id.as_deref(), organization_id).await?;
	Ok(CampaignResponse::new(row, name))
}

/// The campaign again after a change (no scope: the caller already passed
/// it). 404 if it vanished meanwhile.
pub async fn reload(db: &PgPool, id: &str, organization_id: &str) -> ApiResult<CampaignRow> {
	db::find_campaign(db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_found(id))
}

/// A `scheduledAt` that is in the future, else 400.
pub fn future_time(at: Option<DateTime<Utc>>) -> ApiResult<DateTime<Utc>> {
	match at {
		Some(at) if at > Utc::now() => Ok(at),
		_ => Err(errors::invalid_schedule()),
	}
}

/// The caller's API key, which the engine forwards to mail so mail enforces
/// its scope on every send.
pub fn api_key_id(ctx: &AuthContext) -> Option<&str> {
	ctx.api_key_id.as_deref().filter(|id| !id.is_empty())
}

// ---- Calls into the send engine --------------------------------------------
//
// Every handler reaches the engine through these, so the contract with
// `src/engine` is in one place.

/// `previewAudienceCount`: checks the audience (400 when invalid or empty)
/// and records its current size, without freezing it.
pub async fn preview_audience(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
) -> ApiResult<i64> {
	engine::preview_audience_count(state, campaign_id, organization_id)
		.await
		.map_err(audience_error)
}

pub fn audience_error(error: engine::AudienceError) -> ApiError {
	use engine::AudienceError;
	match error {
		AudienceError::Invalid(why) => errors::invalid_audience(why),
		AudienceError::Empty => errors::empty_audience(),
		AudienceError::Internal(error) => ApiError::internal(format!("{error:#}")),
	}
}

/// Queue the start of a campaign already moved to `sending`.
pub async fn start_now(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
	api_key_id: Option<&str>,
) -> ApiResult<()> {
	engine::enqueue_start(state, campaign_id, organization_id, api_key_id)
		.await
		.map_err(|e| {
			tracing::error!(error = %format!("{e:#}"), campaign_id, "Campaign start failed");
			errors::engine_unavailable("start the campaign")
		})
}

/// (Re)schedule the start of a `scheduled` campaign; the caller becomes its
/// launcher (their API key rides along).
pub async fn schedule_start(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
	at: DateTime<Utc>,
	api_key_id: Option<&str>,
) -> ApiResult<()> {
	engine::schedule_start(state, campaign_id, organization_id, at, api_key_id)
		.await
		.map_err(|e| {
			tracing::error!(error = %format!("{e:#}"), campaign_id, "Campaign schedule failed");
			errors::engine_unavailable("schedule the campaign")
		})
}

/// Drop a pending scheduled start (unschedule).
pub async fn cancel_start(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
) -> ApiResult<()> {
	engine::cancel_start(state, campaign_id, organization_id)
		.await
		.map_err(|e| {
			tracing::error!(error = %format!("{e:#}"), campaign_id, "Campaign unschedule failed");
			errors::engine_unavailable("unschedule the campaign")
		})
}

/// `resumeCampaignSend`.
pub async fn resume_send(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
	api_key_id: Option<&str>,
) -> ApiResult<()> {
	engine::resume(state, campaign_id, organization_id, api_key_id)
		.await
		.map_err(|e| {
			tracing::error!(error = %format!("{e:#}"), campaign_id, "Campaign resume failed");
			errors::engine_unavailable("resume the campaign")
		})
}

/// scheduled | sending → cancelled, skipping every recipient not yet handed
/// to mail. `None` when the campaign was no longer cancellable.
pub async fn cancel_send(
	state: &AppState,
	campaign_id: &str,
	organization_id: &str,
) -> ApiResult<Option<u64>> {
	engine::cancel(state, campaign_id, organization_id)
		.await
		.map_err(|e| ApiError::internal(format!("{e:#}")))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn from_domain_reads_the_last_at() {
		assert_eq!(from_domain("a@Acme.Test ").as_deref(), Some("acme.test"));
		assert_eq!(from_domain("a@x.test@y.test").as_deref(), Some("y.test"));
		assert_eq!(from_domain("nope"), None);
		assert_eq!(from_domain("a@ "), None);
		assert_eq!(from_domain(""), None);
	}

	#[test]
	fn future_time_rejects_now_and_the_past() {
		assert!(future_time(None).is_err());
		assert!(future_time(Some(Utc::now() - chrono::Duration::seconds(1))).is_err());
		assert!(future_time(Some(Utc::now() + chrono::Duration::minutes(5))).is_ok());
	}
}
