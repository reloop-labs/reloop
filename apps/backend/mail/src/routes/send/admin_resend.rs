//! `POST /v1/admin/resend/{id}` (`admin-resend-email.route.ts`): a platform
//! admin re-sends a failed email as its original organization from the
//! console. Goes through the normal send path (guards, credits, new log
//! row); the failed row is left as-is. Hidden from the OpenAPI document,
//! not rate limited, not audited.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, audit::RequestInfo, auth::AuthAdmin};

use super::{RawBody, parse_body};
use crate::{
	errors::{
		admin_resend_email_not_found, attachments_cannot_be_resent, only_failed_can_be_resent,
	},
	models::SendEmailResponse,
	pipeline::{SendContext, db, resend::resend_email_controller},
	state::AppState,
};

pub async fn admin_resend_email(
	State(state): State<AppState>,
	AuthAdmin(admin): AuthAdmin,
	Path(id): Path<String>,
	request: RequestInfo,
	RawBody(raw_body): RawBody,
) -> ApiResult<Json<SendEmailResponse>> {
	// No body schema, but Elysia parsed the body: malformed JSON is a 400.
	parse_body(&request, &raw_body)?;
	let Some(email) = db::find_for_admin_resend(&state.db, &id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(admin_resend_email_not_found(&id));
	};
	if email.status != "failed" {
		return Err(only_failed_can_be_resent(&email.status));
	}
	if email.attachments.as_array().is_some_and(|a| !a.is_empty()) {
		return Err(attachments_cannot_be_resent());
	}

	tracing::info!(
		email_id = %id,
		organization_id = %email.organization_id,
		admin_user_id = %admin.user_id,
		"Admin resending failed email"
	);

	let ctx = SendContext {
		organization_id: email.organization_id,
		api_key: state.config.internal_secret.clone(),
		user_id: email
			.user_id
			.or_else(|| Some(admin.user_id.clone()))
			.filter(|id| !id.is_empty()),
		use_internal_inject: true,
		..SendContext::default()
	};
	Ok(Json(
		resend_email_controller(&state, &ctx, &email.id).await?,
	))
}
