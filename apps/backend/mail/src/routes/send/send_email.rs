//! `POST /v1/send` (`send-email.route.ts`).

use axum::{body::Bytes, extract::State, http::HeaderMap, response::Response};
use reloop_service::{
	ApiError, auth::keys::header, middleware::idempotency::IDEMPOTENT_REPLAYED_HEADER,
};

use super::{
	AuditRequest, PeerIp, audit, authenticated, parse_body, rate_limit, respond, send_context,
};
use crate::{
	auth::{MailAuth, MailAuthRejection},
	models::SendEmailResponse,
	pipeline::{controller::send_email_controller, mirror, validate},
	state::AppState,
};

/// Send email
///
/// Send an email through the KumoMTA mail server
#[utoipa::path(
	post,
	path = "/v1/send",
	operation_id = "postApiMailV1Send",
	tag = "Mail",
	security(("apiKey" = [])),
	request_body(content = Object),
	// Request body and responses: replaced by `openapi.json` (the TS schemas).
)]
pub async fn send_email(
	State(state): State<AppState>,
	auth: Result<MailAuth, MailAuthRejection>,
	PeerIp(peer): PeerIp,
	AuditRequest(request): AuditRequest,
	headers: HeaderMap,
	body: Bytes,
) -> Response {
	let auth = match authenticated(&state, "sent", auth, &request) {
		Ok(auth) => auth,
		Err(response) => return response,
	};
	let mut response_headers = Vec::new();
	let mut request_body = None;
	let mut validated = false;
	let mut replayed = false;
	let result: Result<SendEmailResponse, ApiError> = async {
		// Elysia's normalize (exact mirror) ran before validation; the audit
		// records its result too.
		request_body = parse_body(&request, &body)?.map(mirror::send_body);
		let email = validate::send_email_body(request_body.as_ref())?;
		validated = true;
		request_body = serde_json::to_value(&email).ok();

		// Rate limit check — runs after auth so we have org/user IDs.
		response_headers = match rate_limit(&state, &auth, &headers, peer, 1).await {
			Ok(set) => set,
			Err((error, set)) => {
				// ratelimit-* / x-reloop-* headers go on the 429 too.
				response_headers = set;
				return Err(error);
			}
		};

		let ctx = send_context(&state, &auth, &headers);
		let outcome =
			send_email_controller(&state, &ctx, email, header(&headers, "idempotency-key")).await?;
		replayed = outcome.replayed;
		Ok(outcome.response)
	}
	.await;

	audit(
		&state,
		"sent",
		validated.then_some(&auth),
		&request,
		request_body.as_ref(),
		&result,
	);
	if replayed {
		response_headers.push((IDEMPOTENT_REPLAYED_HEADER.to_string(), "true".to_string()));
	}
	respond(&result, &response_headers)
}
