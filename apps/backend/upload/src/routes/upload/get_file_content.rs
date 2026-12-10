//! `GET /v1/files/content?path=...`

use std::collections::HashMap;

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	http::header,
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{AuthNoOrg, AuthType},
	error::ApiFieldError,
};

use crate::{
	app::AppState, db, errors, storage::is_download_only, upload_key::parse_upload_object_key,
};

/// Get uploaded file content
///
/// Return the raw bytes for an uploaded file by storage key. Callers must send the same session cookie or API key used to upload the file.
#[utoipa::path(
	get,
	path = "/v1/files/content",
	tag = "Upload",
	params(("path" = String, Query, description = "Upload object key or public URL")),
	responses(
		(status = 200, description = "The file's bytes", content_type = "application/octet-stream"),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_file_content(
	State(state): State<AppState>,
	AuthNoOrg(ctx): AuthNoOrg,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Response> {
	let raw_path = query
		.ok()
		.and_then(|Query(mut q)| q.remove("path"))
		.filter(|p| !p.is_empty())
		.ok_or_else(missing_path)?;

	let key =
		parse_upload_object_key(&raw_path).ok_or_else(|| errors::file_not_found(&raw_path))?;
	let mut record = db::find_live_by_path(&state.db, &key, Some(&ctx.user_id))
		.await
		.map_err(ApiError::internal)?;
	// Internal callers (other services) may read any user's file.
	if record.is_none() && ctx.auth_type == AuthType::Internal {
		record = db::find_live_by_path(&state.db, &key, None)
			.await
			.map_err(ApiError::internal)?;
	}
	let (path, mime_type) = record.ok_or_else(|| errors::file_not_found(&key))?;

	let bytes = state
		.storage
		.download(&path)
		.await
		.map_err(ApiError::internal)?;
	let download_only = is_download_only(&mime_type);
	let mut response = (
		[
			(header::CONTENT_TYPE, mime_type),
			(header::CACHE_CONTROL, "private, max-age=60".to_string()),
		],
		bytes,
	)
		.into_response();
	// Never render a user's HTML/SVG as a page on the API origin.
	if download_only {
		response.headers_mut().insert(
			header::CONTENT_DISPOSITION,
			header::HeaderValue::from_static("attachment"),
		);
	}
	Ok(response)
}

fn missing_path() -> ApiError {
	ApiError::validation(
		"query",
		vec![ApiFieldError {
			path: "/path".into(),
			message: "Expected string length greater or equal to 1".into(),
		}],
	)
}
