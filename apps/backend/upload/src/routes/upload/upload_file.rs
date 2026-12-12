//! `POST /v1/upload`

use axum::{
	Json,
	extract::{
		Multipart, State,
		multipart::{Field, MultipartError, MultipartRejection},
	},
};
use bytes::{Bytes, BytesMut};
use chrono::{Datelike, Utc};
use reloop_service::{ApiError, ApiResult, auth::AuthNoOrg};

use crate::{
	app::AppState,
	config::{ALLOWED_MIME_TYPES, MAX_FILE_SIZE},
	db::{self, NewUpload},
	errors,
	models::UploadResponse,
	upload_key::{extension, sanitize_filename},
};

/// Upload an image file
///
/// Uploads an image file and returns file metadata with URL
#[utoipa::path(
	post,
	path = "/v1/upload",
	tag = "Upload",
	request_body(content_type = "multipart/form-data", description = "A `file` field with the file to upload"),
	responses(
		(status = 200, body = UploadResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn upload_file(
	State(state): State<AppState>,
	AuthNoOrg(ctx): AuthNoOrg,
	multipart: Result<Multipart, MultipartRejection>,
) -> ApiResult<Json<UploadResponse>> {
	let mut multipart = multipart.map_err(|e| errors::unreadable_body(e.status(), e))?;
	// The first `file` part that is a file (has a filename).
	let mut field = loop {
		match multipart.next_field().await.map_err(multipart_error)? {
			Some(field) if field.name() == Some("file") && field.file_name().is_some() => {
				break field;
			}
			Some(_) => continue,
			None => return Err(errors::no_file_provided()),
		}
	};

	let file_name = field.file_name().unwrap_or_default().to_string();
	let mime_type = field.content_type().unwrap_or_default().to_lowercase();
	if !ALLOWED_MIME_TYPES.contains(&mime_type.as_str()) {
		tracing::warn!(mime_type, file_name, "Invalid file type");
		return Err(errors::invalid_file_type(&mime_type, ALLOWED_MIME_TYPES));
	}
	let (bytes, size) = read_capped(&mut field).await?;
	if size > MAX_FILE_SIZE {
		tracing::warn!(size, file_name, "File too large");
		return Err(errors::file_too_large(size, MAX_FILE_SIZE));
	}

	// Stored as uploads/YYYY/MM/<cuid>.<ext>
	let now = Utc::now();
	let filename = format!("{}.{}", cuid2::create_id(), extension(&file_name));
	let path = format!("uploads/{}/{:02}/{filename}", now.year(), now.month());

	state
		.storage
		.upload(&path, bytes, &mime_type)
		.await
		.map_err(|e| ApiError::internal(format!("S3 upload failed: {e:#}")))?;

	let original_name = sanitize_filename(&file_name);
	let upload = db::insert(
		&state.db,
		NewUpload {
			filename: &filename,
			original_name: &original_name,
			mime_type: &mime_type,
			size: size as i32,
			path: &path,
			user_id: &ctx.user_id,
			organization_id: ctx.organization_id.as_deref(),
		},
	)
	.await
	.map_err(ApiError::internal)?;

	tracing::info!(id = %upload.id, filename, user_id = %ctx.user_id, "File uploaded successfully");
	let url = state.config.s3.public_object_url(&upload.path);
	Ok(Json(UploadResponse::new(upload, url)))
}

/// Reads the file, keeping at most `MAX_FILE_SIZE + 1` bytes but counting
/// all of them.
async fn read_capped(field: &mut Field<'_>) -> ApiResult<(Bytes, usize)> {
	let mut buffer = BytesMut::new();
	let mut size = 0usize;
	while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
		size += chunk.len();
		if buffer.len() <= MAX_FILE_SIZE {
			buffer.extend_from_slice(&chunk);
		}
	}
	Ok((buffer.freeze(), size))
}

fn multipart_error(error: MultipartError) -> ApiError {
	errors::unreadable_body(error.status(), error)
}
