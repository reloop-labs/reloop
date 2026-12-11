use axum::{
	Json,
	extract::{Path, State},
	http::header,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, auth::Auth, error::ApiErrorBody};
use serde::Serialize;
use utoipa::ToSchema;

use super::errors;
use crate::{
	export::record::{self, JobStatus, POLL_INTERVAL_SECONDS},
	state::AppState,
};

/// `contactExportJobResponse`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(example = json!({
	"object": "contact_export",
	"id": "exp_abc123",
	"status": "ready",
	"totalRows": 1520,
	"recipient": "owner@example.com",
	"createdAt": "2026-10-25T10:00:00.000Z",
	"completedAt": "2026-10-25T10:00:12.000Z"
}))]
pub struct ExportJobResponse {
	#[schema(value_type = String, example = "contact_export")]
	pub object: &'static str,
	/// Export job ID
	pub id: String,
	pub status: JobStatus,
	/// Contacts matched (or exported, once ready)
	pub total_rows: i64,
	/// Account email the download link is sent to
	pub recipient: String,
	#[schema(format = DateTime)]
	pub created_at: String,
	/// When the job finished; null while it runs
	#[schema(format = DateTime)]
	pub completed_at: Option<String>,
}

/// Get Export Status
///
/// Returns the status of an emailed contacts export started with Email Contacts Export. Poll until `status` is `ready` (the download link was emailed) or `failed`. While the job runs the response includes `Retry-After` with the seconds to wait before polling again.
#[utoipa::path(
	get,
	path = "/v1/exports/{export_id}",
	operation_id = "getApiContactsV1ExportsByExport_id",
	tag = "Contact",
	params(("export_id" = String, Path, description = "Export job ID returned by Email Contacts Export")),
	responses(
		(status = 200, body = ExportJobResponse),
		(status = 401, body = ApiErrorBody),
		(status = 403, description = "Restricted API key", body = ApiErrorBody),
		(status = 404, body = ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn export_status(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(export_id): Path<String>,
) -> Result<Response, ApiError> {
	if super::is_restricted(&state.db, &ctx).await? {
		return Err(errors::restricted_key());
	}
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	// Ids are `exp_<cuid2>`; anything else cannot exist, so no Redis lookup.
	if !crate::export::token::is_export_id(&export_id) {
		return Err(errors::export_not_found(&export_id));
	}
	let cache = record::cache(&state.redis);
	let record = record::read(&cache, &export_id)
		.await
		.map_err(errors::database)?;
	// Another organization's job is reported as missing, not forbidden.
	let Some(mut record) = record.filter(|r| r.organization_id == organization_id) else {
		return Err(errors::export_not_found(&export_id));
	};

	// A job that is still "running" while nobody holds its organization's
	// export lock died with its process (restart, crash). Report it failed
	// instead of letting clients poll for 7 days.
	if record.status.is_running()
		&& record::lock_held(&cache, &record::email_lock_key(organization_id)).await == Some(false)
	{
		let completed_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
		record::update(
			&cache,
			&export_id,
			JobStatus::Failed,
			None,
			Some(completed_at.clone()),
		)
		.await;
		record.status = JobStatus::Failed;
		record.completed_at = Some(completed_at);
	}

	let running = record.status.is_running();
	let body = Json(ExportJobResponse {
		object: "contact_export",
		id: export_id,
		status: record.status,
		total_rows: record.total_rows,
		recipient: record.recipient,
		created_at: record.created_at,
		completed_at: record.completed_at,
	});
	Ok(if running {
		(
			[(header::RETRY_AFTER, POLL_INTERVAL_SECONDS.to_string())],
			body,
		)
			.into_response()
	} else {
		body.into_response()
	})
}
