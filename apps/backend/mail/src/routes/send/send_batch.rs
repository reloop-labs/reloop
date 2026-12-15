//! `POST /v1/send/batch` (`send-batch.route.ts`).

use axum::{body::Bytes, extract::State, http::HeaderMap, response::Response};
use reloop_service::{ApiError, auth::keys::header};
use serde_json::Value;

use super::{
	AuditRequest, PeerIp, audit, authenticated, parse_body, rate_limit, respond, send_context,
};
use crate::{
	auth::{MailAuth, MailAuthRejection},
	models::SendBatchResponse,
	pipeline::{
		batch::{parse_batch_validation_mode, send_batch_controller},
		mirror, validate,
	},
	state::AppState,
};

/// Send batch emails
///
/// Send up to 100 emails in one request. Each email takes the same fields as Send email and goes through the same checks, tracking and billing; recipients are not stored as contacts. Every email is validated before any is sent. With the default `x-batch-validation: strict`, one invalid email rejects the whole batch (the error names its index). With `x-batch-validation: permissive`, invalid emails are skipped and listed in `errors` while the rest send. An `Idempotency-Key` header applies per email as `<key>:<index>`, so a retried batch never sends an email twice. `data` lists accepted emails with their request `index`; if none were accepted the request fails with the first email's error.
#[utoipa::path(
	post,
	path = "/v1/send/batch",
	operation_id = "postApiMailV1SendBatch",
	tag = "Mail",
	security(("apiKey" = [])),
	request_body(content = Object),
	// Header parameters, request body and responses: replaced by `openapi.json`.
)]
pub async fn send_batch(
	State(state): State<AppState>,
	auth: Result<MailAuth, MailAuthRejection>,
	PeerIp(peer): PeerIp,
	AuditRequest(request): AuditRequest,
	headers: HeaderMap,
	body: Bytes,
) -> Response {
	let auth = match authenticated(&state, "batch_sent", auth, &request) {
		Ok(auth) => auth,
		Err(response) => return response,
	};
	let mut response_headers = Vec::new();
	let mut request_body = None;
	let mut validated = false;
	let result: Result<SendBatchResponse, ApiError> = async {
		// Elysia's normalize (exact mirror) ran before validation; the audit
		// records its result too.
		request_body = parse_body(&request, &body)?.map(mirror::batch_body);
		let emails = validate::send_batch_body(request_body.as_ref())?;
		validated = true;
		request_body = Some(Value::Array(
			emails
				.iter()
				.filter_map(|email| serde_json::to_value(email).ok())
				.collect(),
		));

		// Volume layers charge one unit per email in the batch.
		response_headers =
			match rate_limit(&state, &auth, &headers, peer, emails.len() as i64).await {
				Ok(set) => set,
				Err((error, set)) => {
					response_headers = set;
					return Err(error);
				}
			};

		let ctx = send_context(&state, &auth, &headers);
		Ok(send_batch_controller(
			&state,
			&ctx,
			emails,
			parse_batch_validation_mode(header(&headers, "x-batch-validation")),
			header(&headers, "idempotency-key"),
		)
		.await?)
	}
	.await;

	audit(
		&state,
		"batch_sent",
		validated.then_some(&auth),
		&request,
		request_body.as_ref(),
		&result,
	);
	respond(&result, &response_headers)
}
