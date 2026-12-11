use axum::{
	Json,
	body::Bytes,
	extract::State,
	http::{StatusCode, header},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError,
	auth::Auth,
	error::{ApiErrorBody, ApiFieldError},
	middleware::route_limit::RouteLimit,
};
use serde::Serialize;
use utoipa::ToSchema;

use super::{errors, fail, route_limit, with_headers};
use crate::{
	export::{
		job::{self, Job},
		query::{self, ExportFilter, MAX_ROWS},
		record::{
			self, EMAIL_LOCK_TTL_SECONDS, JobRecord, JobStatus, LockGuard, POLL_INTERVAL_SECONDS,
		},
	},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "export-contacts-email",
	max: 3,
	window_seconds: 3600,
};

/// `contactExportEmailResponse`.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExportEmailResponse {
	/// Background export job identifier
	pub export_id: String,
	pub status: JobStatus,
	/// Poll this URL (also sent as the `Location` header) for the job's status.
	pub status_url: String,
	/// Contacts matched for the export
	pub total_rows: i64,
	/// Account email the download link will be sent to
	pub recipient: String,
}

/// The JSON body; an empty body means no filters.
fn parse_body(body: &[u8]) -> Result<ExportFilter, ApiError> {
	if body.iter().all(u8::is_ascii_whitespace) {
		return Ok(ExportFilter::default());
	}
	let mut de = serde_json::Deserializer::from_slice(body);
	serde_path_to_error::deserialize(&mut de).map_err(|error| {
		if error.inner().is_syntax() || error.inner().is_eof() {
			return ApiError::malformed_body();
		}
		let path = error.path().to_string();
		ApiError::validation(
			"body",
			vec![ApiFieldError {
				path: if path == "." {
					String::new()
				} else {
					format!("/{}", path.replace('.', "/"))
				},
				message: error.inner().to_string(),
			}],
		)
	})
}

async fn recipient_email(state: &AppState, user_id: &str) -> Result<String, ApiError> {
	let email: Option<String> =
		sqlx::query_scalar(r#"SELECT email FROM "user" WHERE id = $1 LIMIT 1"#)
			.bind(user_id)
			.fetch_optional(&state.db)
			.await
			.map_err(errors::database)?;
	email
		.filter(|e| !e.is_empty())
		.ok_or_else(errors::no_recipient)
}

/// Email Contacts Export
///
/// Queues a CSV export of the filtered contacts and emails a 7-day signed download link to the requesting user's account email. Returns 202 immediately with a `Location` header; generation, S3 upload, and delivery happen in the background. Poll `GET /api/contacts/v1/exports/{export_id}` (the `Location` URL) until `status` is `ready` or `failed`, waiting `Retry-After` seconds between polls. Rate-limited to 3 per hour per organization. API keys restricted to specific domains get 403.
#[utoipa::path(
	post,
	path = "/v1/export/email",
	operation_id = "postApiContactsV1ExportEmail",
	tag = "Contact",
	request_body(content = ExportFilter, content_type = "application/json"),
	responses(
		(status = 202, body = ExportEmailResponse, headers(
			("Location" = String, description = "The job's status URL"),
			("Retry-After" = i64, description = "Seconds to wait before polling"),
		)),
		(status = 400, description = "The user has no email address", body = ApiErrorBody),
		(status = 401, body = ApiErrorBody),
		(status = 403, description = "Restricted API key", body = ApiErrorBody),
		(status = 404, description = "No contacts match", body = ApiErrorBody),
		(status = 413, description = "More than 200,000 contacts match", body = ApiErrorBody),
		(status = 422, body = ApiErrorBody),
		(status = 429, description = "Rate limited or an emailed export is already running", body = ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn email_export(State(state): State<AppState>, Auth(ctx): Auth, body: Bytes) -> Response {
	let filter = match parse_body(&body) {
		Ok(filter) => filter,
		Err(error) => return error.into_response(),
	};
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let limit_headers = match route_limit(&state.redis, &LIMIT, Some(&organization_id)).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	let result = async {
		if super::is_restricted(&state.db, &ctx).await? {
			return Err(errors::restricted_key());
		}
		let too_long = filter.too_long();
		if !too_long.is_empty() {
			return Err(errors::filter_too_long("body", &too_long));
		}
		let recipient = recipient_email(&state, &ctx.user_id).await?;
		let total = query::count(&state.db, &organization_id, &filter)
			.await
			.map_err(errors::database)?;
		if total == 0 {
			return Err(errors::nothing_to_export());
		}
		if total > MAX_ROWS {
			return Err(errors::too_large(total));
		}

		let cache = record::cache(&state.redis);
		let lock_key = record::email_lock_key(&organization_id);
		if !record::acquire_lock(&cache, &lock_key, EMAIL_LOCK_TTL_SECONDS).await {
			return Err(errors::email_in_progress());
		}
		let lock = LockGuard::new(cache.clone(), lock_key);

		let export_id = format!("exp_{}", cuid2::create_id());
		let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
		record::write(
			&cache,
			&export_id,
			&JobRecord {
				organization_id: organization_id.clone(),
				status: JobStatus::Queued,
				total_rows: total,
				recipient: recipient.clone(),
				created_at,
				completed_at: None,
			},
		)
		.await
		.map_err(errors::database)?;

		job::spawn(
			state.clone(),
			Job {
				export_id: export_id.clone(),
				organization_id: organization_id.clone(),
				recipient: recipient.clone(),
				filter,
				total,
			},
			lock,
		);

		Ok(ExportEmailResponse {
			status_url: record::status_path(&export_id),
			export_id,
			status: JobStatus::Queued,
			total_rows: total,
			recipient,
		})
	}
	.await;

	match result {
		Ok(response) => {
			let location = response.status_url.clone();
			with_headers(
				(
					StatusCode::ACCEPTED,
					[
						(header::LOCATION, location),
						(header::RETRY_AFTER, POLL_INTERVAL_SECONDS.to_string()),
					],
					Json(response),
				)
					.into_response(),
				&limit_headers,
			)
		}
		Err(error) => fail(error, &limit_headers),
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::export::query::ContactStatus;

	#[test]
	fn bodies() {
		assert!(parse_body(b"").unwrap().search.is_none());
		assert!(parse_body(b"{}").unwrap().status.is_none());
		let filter = parse_body(br#"{"status":"blocked","search":"a","extra":1}"#).unwrap();
		assert_eq!(filter.status, Some(ContactStatus::Blocked));
		let error = parse_body(br#"{"status":"nope"}"#).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/status");
		assert_eq!(parse_body(b"{").unwrap_err().status.as_u16(), 400);
	}
}
