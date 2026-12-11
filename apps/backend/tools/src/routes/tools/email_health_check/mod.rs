//! `email-health-check`: one address (the temp-email check plus a health
//! presentation), or up to 1,000 as a background batch job polled by token.
//! Port of `routes/tools/email-health-check`.
//!
//! Batch order (README contract): reserve a process slot, count the hourly
//! per-IP limit, parse (the 1,000 cap applies before de-duplicating), charge
//! the global DNS budget, write the job record, then spawn the job in the
//! slot. The token (128 bits) is the only thing guarding the uploaded
//! addresses, so it is never logged.

pub mod csv;
pub mod errors;
pub mod health;
pub mod job;
pub mod models;

use std::{io::Read, sync::Arc};

use axum::{
	Json,
	body::Bytes,
	extract::{FromRequest, Multipart, Path, Request, State, rejection::BytesRejection},
	http::{Uri, header},
};
use reloop_service::{ApiError, ApiResult, error::ApiErrorBody};
use serde_json::Value;

use self::{
	csv::{ParsedBatch, parse_csv_or_text, parse_json_array},
	job::JobStore,
	models::{BatchCreateBody, BatchCreateResponse, BatchJob, EmailHealthCheckResponse, JobStatus},
};
use super::temp_email_checker::{
	email_from_body, email_from_query,
	js::{body_too_large, invalid, js_len, optional_string},
	live_dns,
	models::CheckBody,
};
use crate::{
	config::limits::{MAX_BATCH_ADDRESSES, MAX_BATCH_CSV_BYTES, dns_cost::BATCH_PER_ADDRESS},
	errors as shared_errors, limits,
	state::AppState,
};

/// `t.String({ maxLength: 320 })` on each `emails` entry.
const MAX_BATCH_EMAIL_LENGTH: usize = 320;
/// `params.token` `maxLength`.
const MAX_TOKEN_LENGTH: usize = 64;

async fn single(state: &AppState, input: &str) -> ApiResult<Json<EmailHealthCheckResponse>> {
	let result = health::health_check(&live_dns(state), input).await?;
	tracing::info!(
		domain = result.check.domain.as_deref().unwrap_or_default(),
		verdict = ?result.check.verdict,
		health_status = ?result.health.status,
		"Evaluated single address"
	);
	Ok(Json(result))
}

/// Email health check
///
/// Evaluates syntax, disposable provider presence, role mailbox status, free provider classification, and active DNS MX records. Public and unauthenticated. Nothing is stored.
#[utoipa::path(post, path = "/v1/email-health-check", tag = "Tools",
	request_body = CheckBody,
	responses(
		(status = 200, description = "Evaluation with health presentation", body = EmailHealthCheckResponse),
		(status = 400, description = "Empty or too long input", body = ApiErrorBody),
		(status = 422, description = "Invalid request", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<EmailHealthCheckResponse>> {
	single(&state, &email_from_body(body)?).await
}

/// `GET /v1/email-health-check` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	uri: Uri,
) -> ApiResult<Json<EmailHealthCheckResponse>> {
	single(&state, &email_from_query(&uri)?).await
}

/// What the batch request carried (`file` wins over `emails`, as in TS).
#[derive(Debug, Default)]
struct BatchInput {
	emails: Option<Vec<String>>,
	file: Option<String>,
}

fn too_many_emails(on: &str) -> ApiError {
	invalid(
		on,
		"/emails",
		&format!("Expected array length less or equal to {MAX_BATCH_ADDRESSES}"),
	)
}

fn check_emails(emails: &[String], on: &str) -> ApiResult<()> {
	if emails.len() > MAX_BATCH_ADDRESSES {
		return Err(too_many_emails(on));
	}
	for (index, email) in emails.iter().enumerate() {
		if js_len(email) > MAX_BATCH_EMAIL_LENGTH {
			return Err(invalid(
				on,
				&format!("/emails/{index}"),
				&format!("Expected string length less or equal to {MAX_BATCH_EMAIL_LENGTH}"),
			));
		}
	}
	Ok(())
}

fn json_input(body: Result<Bytes, BytesRejection>) -> ApiResult<BatchInput> {
	let body = super::temp_email_checker::js::json_object(body)?;
	let emails = match body.get("emails") {
		None => None,
		Some(Value::Array(items)) => {
			if items.len() > MAX_BATCH_ADDRESSES {
				return Err(too_many_emails("body"));
			}
			let mut emails = Vec::with_capacity(items.len());
			for (index, item) in items.iter().enumerate() {
				let Value::String(email) = item else {
					return Err(invalid(
						"body",
						&format!("/emails/{index}"),
						"Expected string",
					));
				};
				emails.push(email.clone());
			}
			check_emails(&emails, "body")?;
			Some(emails)
		}
		Some(_) => return Err(invalid("body", "/emails", "Expected array")),
	};
	let file = optional_string(body.get("file"), "body", "file", 0, MAX_BATCH_CSV_BYTES)?;
	Ok(BatchInput { emails, file })
}

fn multipart_error(error: axum::extract::multipart::MultipartError) -> ApiError {
	if error.status().as_u16() == 413 {
		body_too_large()
	} else {
		ApiError::malformed_body()
	}
}

/// A multipart upload: `file` (a file part or a text field) and/or repeated
/// `emails` text fields. A file over 512 KB is refused while streaming.
async fn multipart_input(mut multipart: Multipart) -> ApiResult<BatchInput> {
	let mut input = BatchInput::default();
	while let Some(mut field) = multipart.next_field().await.map_err(multipart_error)? {
		match field.name() {
			Some("file") => {
				if input.file.is_some() {
					return Err(invalid("body", "/file", "Expected a single file"));
				}
				let is_file = field.file_name().is_some();
				let mut bytes = Vec::new();
				while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
					if bytes.len() + chunk.len() > MAX_BATCH_CSV_BYTES {
						return Err(invalid(
							"body",
							"/file",
							&format!("Expected file size less or equal to {MAX_BATCH_CSV_BYTES}"),
						));
					}
					bytes.extend_from_slice(&chunk);
				}
				let text = String::from_utf8_lossy(&bytes).into_owned();
				if !is_file && js_len(&text) > MAX_BATCH_CSV_BYTES {
					return Err(invalid(
						"body",
						"/file",
						&format!("Expected string length less or equal to {MAX_BATCH_CSV_BYTES}"),
					));
				}
				input.file = Some(text);
			}
			Some("emails") => {
				let text = field.text().await.map_err(multipart_error)?;
				let emails = input.emails.get_or_insert_with(Vec::new);
				emails.push(text);
				check_emails(emails, "body")?;
			}
			_ => {}
		}
	}
	Ok(input)
}

/// Reads and parses the batch body (after the slot and the hourly limit).
async fn parse_batch(request: Request, state: &AppState) -> ApiResult<ParsedBatch> {
	let is_multipart = request
		.headers()
		.get(header::CONTENT_TYPE)
		.and_then(|value| value.to_str().ok())
		.is_some_and(|value| {
			value
				.trim_start()
				.to_ascii_lowercase()
				.starts_with("multipart/form-data")
		});
	let input = if is_multipart {
		let multipart = Multipart::from_request(request, state)
			.await
			.map_err(|_| ApiError::malformed_body())?;
		multipart_input(multipart).await?
	} else {
		json_input(Bytes::from_request(request, state).await)?
	};
	match (input.file, input.emails) {
		(Some(file), _) => parse_csv_or_text(&file),
		(None, Some(emails)) => parse_json_array(&emails),
		(None, None) => Err(errors::missing_emails_or_file()),
	}
}

/// 128 random bits as hex, from the OS CSPRNG.
fn random_token() -> std::io::Result<String> {
	let mut bytes = [0u8; 16];
	std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
	Ok(hex::encode(bytes))
}

/// `[0-9a-f]{32}`: the only tokens [`random_token`] (and the TS service)
/// hand out.
fn is_token_shape(token: &str) -> bool {
	token.len() == 32
		&& token
			.bytes()
			.all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Batch health check
///
/// Accepts an array of email strings or a multipart CSV file (max 1,000 addresses, 512 KB). Returns an async job token to poll. Results, including the submitted addresses, are kept in Redis for 1 hour so they can be polled, then deleted.
#[utoipa::path(post, path = "/v1/email-health-check/batch", tag = "Tools",
	request_body(content = BatchCreateBody, description = "JSON `{emails}` or `{file}`, or multipart/form-data with a `file` part"),
	responses(
		(status = 200, description = "Job queued", body = BatchCreateResponse),
		(status = 400, description = "Missing, empty or too large input", body = ApiErrorBody),
		(status = 422, description = "Invalid request", body = ApiErrorBody),
		(status = 429, description = "Batch rate limit exceeded", body = ApiErrorBody),
		(status = 503, description = "Batch checks or the DNS budget are busy", body = ApiErrorBody),
	))]
pub async fn batch_create(
	State(state): State<AppState>,
	request: Request,
) -> ApiResult<Json<BatchCreateResponse>> {
	// A slot first, so a burst can't all pass the checks below.
	let Some(slot) = state.batch_slots.try_reserve() else {
		return Err(shared_errors::batch_busy());
	};
	let outcome = limits::consume(
		&state.redis,
		&limits::EMAIL_HEALTH_BATCH,
		limits::request_ip(&request),
	)
	.await;
	if outcome.limited {
		return Err(errors::batch_rate_limited());
	}

	let parsed = parse_batch(request, &state).await?;

	state
		.dns_budget
		.charge(i64::from(parsed.total_unique) * BATCH_PER_ADDRESS)
		.await
		.map_err(shared_errors::busy)?;

	let token = random_token().map_err(ApiError::internal)?;
	let record = job::new_job(
		token.clone(),
		parsed.total_uploaded,
		parsed.total_unique,
		parsed.duplicates_removed,
	);
	if let Err(error) = state.cache.save(&record).await {
		tracing::warn!(error = %error, "Could not store a batch job record");
		return Err(errors::job_store_failed());
	}

	slot.spawn(job::process(
		Arc::new(live_dns(&state)),
		state.cache.clone(),
		token.clone(),
		parsed.emails,
	));
	tracing::info!(
		total_unique = parsed.total_unique,
		duplicates_removed = parsed.duplicates_removed,
		"Created batch job"
	);

	Ok(Json(BatchCreateResponse {
		poll_url: format!("/api/tools/v1/email-health-check/batch/{token}"),
		token,
		status: JobStatus::Queued,
	}))
}

/// Poll batch results
///
/// Returns job status (queued, running, done, failed) and complete per-address evaluation results with list health summary once completed.
#[utoipa::path(get, path = "/v1/email-health-check/batch/{token}", tag = "Tools",
	params(("token" = String, Path, description = "The unique batch job token returned from /batch.", max_length = 64)),
	responses(
		(status = 200, description = "Job status and results", body = BatchJob),
		(status = 404, description = "Job not found", body = ApiErrorBody),
		(status = 422, description = "Invalid token", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn batch_poll(
	State(state): State<AppState>,
	Path(token): Path<String>,
) -> ApiResult<Json<BatchJob>> {
	if js_len(&token) > MAX_TOKEN_LENGTH {
		return Err(invalid(
			"params",
			"/token",
			&format!("Expected string length less or equal to {MAX_TOKEN_LENGTH}"),
		));
	}
	// Shape first: a token we never issued is not worth a Redis read.
	if !is_token_shape(&token) {
		return Err(errors::job_not_found());
	}
	state
		.cache
		.load(&token)
		.await
		.map(Json)
		.ok_or_else(errors::job_not_found)
}

#[cfg(test)]
mod tests;
