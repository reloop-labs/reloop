//! `POST /v1/verify` (TS: `routes/kumomta/verify/*`).
//! Hidden. `authKey`: maps the API key to its owner and reports whether the
//! organization's domain is active.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthKey};

use super::{
	db,
	models::{VerifyBody, VerifyResponse},
};
use crate::{errors, extract::JsonBody, state::AppState};

/// Verify
///
/// Internal verification endpoint mapping POST API keys to their owner and checking domain verification status.
pub async fn verify_sender(
	State(state): State<AppState>,
	AuthKey(ctx): AuthKey,
	JsonBody(body): JsonBody<VerifyBody>,
) -> ApiResult<Json<VerifyResponse>> {
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let is_verified = verify_domain(&state, &body.domain, &organization_id).await?;
	Ok(Json(VerifyResponse {
		user_id: ctx.user_id,
		organization_id,
		is_verified,
	}))
}

/// `verifyDomainController`.
async fn verify_domain(state: &AppState, domain_name: &str, org_id: &str) -> ApiResult<bool> {
	let result = async {
		let status = db::domain_status(&state.db, domain_name, org_id)
			.await
			.map_err(ApiError::internal)?;
		let Some(status) = status else {
			return Err(errors::kumomta::domain_not_found(domain_name));
		};
		Ok(status == "active")
	}
	.await;
	if let Err(error) = &result {
		tracing::error!(
			"Error verifying domain {domain_name}: {}",
			error.body.message
		);
	}
	result
}
