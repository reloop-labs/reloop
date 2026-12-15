//! `POST /v1/resend/{id}` (`resend-email.route.ts`).

use axum::{
	extract::{Path, State},
	http::HeaderMap,
	response::Response,
};
use reloop_service::ApiError;
use serde_json::Value;

use super::{
	AuditRequest, PeerIp, RawBody, audit, authenticated, parse_body, rate_limit, respond,
	send_context,
};
use crate::{
	auth::{MailAuth, MailAuthRejection},
	models::SendEmailResponse,
	pipeline::resend::resend_email_controller,
	state::AppState,
};

/// Resend email
///
/// Resend a previously sent or failed email by its log ID
#[utoipa::path(
	post,
	path = "/v1/resend/{id}",
	operation_id = "postApiMailV1ResendById",
	tag = "Mail",
	security(("apiKey" = [])),
	params(("id" = String, Path, description = "Email log ID to resend")),
	// Parameters and responses: replaced by `openapi.json`.
)]
pub async fn resend_email(
	State(state): State<AppState>,
	auth: Result<MailAuth, MailAuthRejection>,
	PeerIp(peer): PeerIp,
	AuditRequest(request): AuditRequest,
	headers: HeaderMap,
	Path(id): Path<String>,
	RawBody(raw_body): RawBody,
) -> Response {
	let auth = match authenticated(&state, "sent", auth, &request) {
		Ok(auth) => auth,
		Err(response) => return response,
	};
	// The route has no body schema, but Elysia still parsed the body: a
	// malformed one is the 400 before the handler (and before `auth`
	// resolved, so its audit entry has no organization), and an object or
	// array is the audit entry's `requestBody`. The resend ignores it.
	let request_body = match parse_body(&request, &raw_body) {
		Ok(parsed) => parsed.filter(|v| matches!(v, Value::Object(_) | Value::Array(_))),
		Err(error) => {
			let result: Result<SendEmailResponse, ApiError> = Err(error);
			audit(&state, "sent", None, &request, None, &result);
			return respond(&result, &[]);
		}
	};
	let mut response_headers = Vec::new();
	let result: Result<SendEmailResponse, ApiError> = async {
		// Rate limit check — runs after auth so we have org/user IDs.
		response_headers = match rate_limit(&state, &auth, &headers, peer, 1).await {
			Ok(set) => set,
			Err((error, set)) => {
				response_headers = set;
				return Err(error);
			}
		};

		let ctx = send_context(&state, &auth, &headers);
		Ok(resend_email_controller(&state, &ctx, &id).await?)
	}
	.await;

	audit(
		&state,
		"sent",
		Some(&auth),
		&request,
		request_body.as_ref(),
		&result,
	);
	respond(&result, &response_headers)
}
