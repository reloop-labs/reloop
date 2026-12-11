//! `/v1/*`: templates and their versions. Every endpoint requires `Auth`
//! (session, API key or OAuth with an active organization).
//!
//! Each handler follows the same steps, through [`Call`]:
//! 1. parse and validate the input (`validate.rs`);
//! 2. load the template through [`require_template`] (404 for another
//!    organization's or a deleted one);
//! 3. change it (`db.rs`);
//! 4. [`Call::respond`] or [`Call::respond_audited`].

pub mod create;
pub mod delete;
pub mod duplicate;
pub mod get;
pub mod get_by_slug;
pub mod list;
pub mod test_send;
pub mod update;
pub mod versions;

use axum::{
	Json,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, audit::AuditResource, auth::AuthContext};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgExecutor;

use crate::{
	audit::{self, AuditEntry, Outcome, RequestInfo},
	db, errors,
	models::TemplateRow,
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
	/// on `resource` whether it succeeded or not.
	pub fn respond_audited<T: Serialize>(
		self,
		resource: &'static AuditResource,
		action: &'static str,
		result: ApiResult<T>,
	) -> Response {
		self.build_response(Some((resource, action)), result)
	}

	fn build_response<T: Serialize>(
		self,
		audit: Option<(&'static AuditResource, &'static str)>,
		result: ApiResult<T>,
	) -> Response {
		match result {
			Ok(value) => {
				// Serialized once, for the response and the audit entry.
				let json = match serde_json::to_value(&value) {
					Ok(json) => json,
					Err(error) => return ApiError::internal(error).into_response(),
				};
				if let Some((resource, action)) = audit {
					self.audit(
						resource,
						action,
						StatusCode::OK,
						Outcome::Success(json.clone()),
					);
				}
				(StatusCode::OK, Json(json)).into_response()
			}
			Err(error) => {
				if let Some((resource, action)) = audit {
					self.audit(
						resource,
						action,
						error.status,
						Outcome::Failure(&error.body),
					);
				}
				error.into_response()
			}
		}
	}

	fn audit(
		&self,
		resource: &'static AuditResource,
		action: &'static str,
		status: StatusCode,
		outcome: Outcome,
	) {
		audit::publish(
			&self.state.bus,
			&AuditEntry {
				resource,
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

/// `Auth` guarantees an organization.
pub fn organization_id(ctx: &AuthContext) -> &str {
	ctx.organization_id.as_deref().unwrap_or_default()
}

/// `findByIdAndOrg` or 404. Validates the path id first.
pub async fn require_template(
	db: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
) -> ApiResult<TemplateRow> {
	validate::path_id("id", id)?;
	db::find_template(db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_found(id))
}
