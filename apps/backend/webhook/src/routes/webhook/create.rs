//! `POST /v1/`: create a webhook. The only response, besides reveal and
//! rotate, that carries the plaintext signing secret.

use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use reloop_service::{ApiResult, auth::Auth};

use super::{Call, generate_webhook_secret, webhook_response};
use crate::{
	audit::RequestInfo,
	db::{self, NewWebhook},
	errors,
	models::WebhookResponse,
	state::AppState,
	validate::{self, UrlPolicy},
};

/// Elysia returned 200 here even though the route documented 201.
pub const CREATE_STATUS: StatusCode = StatusCode::OK;

/// Create webhook
///
/// Creates a new webhook for the active organization
#[utoipa::path(
	post,
	path = "/v1/",
	tag = "Webhooks",
	operation_id = "postApiWebhookV1",
	request_body = crate::models::CreateWebhookBody,
	responses(
		(status = 200, body = WebhookResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_webhook(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	// Never cache or proxy-store the plaintext secret.
	call.no_store();
	let result: ApiResult<WebhookResponse> = async {
		let body = call.json_body(&body)?;
		let input = validate::create_body(body.as_ref())?;
		validate::check_destination(
			&input.url,
			UrlPolicy {
				local_development: !state.config.is_production(),
			},
		)?;
		let organization_id = call.organization_id();

		let secret = generate_webhook_secret();
		let encrypted = state
			.secrets
			.encrypt(&secret)
			.map_err(errors::secret_unavailable)?;
		let id = format!("wh_{}", cuid2::create_id());
		db::create_webhook(
			&state.db,
			&NewWebhook {
				id: &id,
				name: &input.description,
				url: &input.url,
				encrypted_secret: &encrypted,
				organization_id,
				user_id: &ctx.user_id,
				events: &input.events,
			},
		)
		.await
		.map_err(|error| {
			tracing::error!(error = %error, "Error creating webhook");
			errors::create_failed()
		})?;
		tracing::info!(webhook_id = %id, organization_id, "Created webhook");

		let mut response = webhook_response(&state, &id, organization_id)
			.await
			.map_err(|e| {
				if e.status == 404 {
					errors::create_failed()
				} else {
					e
				}
			})?;
		// Echo the subscribed events in request order, like TS.
		response.events = input.events;
		response.secret = secret;
		Ok(response)
	}
	.await;
	call.respond_audited(CREATE_STATUS, "created", result)
}
