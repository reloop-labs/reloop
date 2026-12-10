//! `GET /v1/{log_id}`: one log entry, with the email it is about when its
//! metadata names one.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use serde_json::Value;

use super::get_email_log;
use crate::{app::AppState, db, errors, js::truthy, models::LogDetail, scope, validate};

/// The email id in a log's metadata: the first truthy of `emailId`,
/// `email_id` and `email_log_id`, if that is a string.
pub fn metadata_email_id(metadata: &Value) -> Option<&str> {
	["emailId", "email_id", "email_log_id"]
		.into_iter()
		.map(|key| metadata.get(key))
		.find(|value| truthy(*value))
		.flatten()
		.and_then(Value::as_str)
}

/// Get Log
///
/// Returns a single log entry by id.
#[utoipa::path(
	get,
	path = "/v1/{log_id}",
	tag = "Logs",
	operation_id = "getApiLogsV1ByLog_id",
	params(("log_id" = String, Path, description = "Unique log identifier", min_length = 1)),
	responses(
		(status = 200, body = LogDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_log(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(log_id): Path<String>,
) -> ApiResult<Json<LogDetail>> {
	validate::path_id("log_id", &log_id)?;
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let row = db::find_log(&state.db, organization_id, &log_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::log_not_found(&log_id))?;

	// Enrichment is best effort: a missing or failing email is left out, and
	// so is one a restricted API key may not read.
	let email = match metadata_email_id(&row.metadata) {
		Some(email_id) => {
			let scope = scope::email_scope(&state.db, &ctx).await?;
			get_email_log::load(&state.db, organization_id, &scope, email_id)
				.await
				.inspect_err(
					|error| tracing::warn!(log_id, error = %error, "Email enrichment failed"),
				)
				.ok()
				.flatten()
		}
		None => None,
	};
	Ok(Json(LogDetail::new(row, email)))
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn email_id_is_the_first_truthy_key_and_must_be_a_string() {
		assert_eq!(
			metadata_email_id(&json!({"emailId": "e1", "email_id": "e2"})),
			Some("e1")
		);
		assert_eq!(
			metadata_email_id(&json!({"emailId": "", "email_log_id": "e3"})),
			Some("e3")
		);
		assert_eq!(
			metadata_email_id(&json!({"emailId": 5, "email_id": "e2"})),
			None
		);
		assert_eq!(metadata_email_id(&json!({})), None);
		assert_eq!(metadata_email_id(&Value::Null), None);
	}
}
