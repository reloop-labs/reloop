//! `POST /v1/{id}/test`. The logic is in `crate::test_send`.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiError, ApiResult, auth::Auth, scope::SenderScope};

use super::Call;
use crate::{
	audit::RequestInfo,
	db,
	models::{SuccessResponse, TemplateRow, TestTemplateBody},
	state::AppState,
	test_send::{Limits, MailTarget, TestSendSource, send_test_email},
	validate,
};

/// Postgres behind [`TestSendSource`].
struct Db<'a>(&'a sqlx::PgPool);

impl TestSendSource for Db<'_> {
	async fn template(&self, id: &str, organization_id: &str) -> ApiResult<Option<TemplateRow>> {
		validate::path_id("id", id)?;
		db::find_template(self.0, id, organization_id)
			.await
			.map_err(ApiError::internal)
	}

	async fn latest_html(&self, template_id: &str) -> ApiResult<Option<String>> {
		db::latest_rendered_html(self.0, template_id)
			.await
			.map_err(ApiError::internal)
	}

	async fn api_key_scope(&self, api_key_id: &str) -> ApiResult<SenderScope> {
		reloop_service::scope::load(self.0, api_key_id)
			.await
			.map_err(ApiError::internal)
	}
}

/// Send test email
///
/// Sends a test email for the template with resolved variables. A restricted API key may only send from addresses in its scope. Limited per organization (default 30 per hour).
#[utoipa::path(
	post,
	path = "/v1/{id}/test",
	tag = "Templates",
	operation_id = "postApiTemplateV1ByIdTest",
	params(("id" = String, Path, description = "Template ID")),
	request_body = TestTemplateBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn test_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::test_body(body.as_ref())?;
		let url = state.config.mail_send_url();
		send_test_email(
			&Db(&state.db),
			&state.redis,
			&Limits {
				org_max: state.config.test_send_org_max,
				window_seconds: state.config.test_send_window_seconds,
			},
			&MailTarget {
				http: &state.http,
				url: &url,
				internal_secret: &state.config.internal_secret,
			},
			&ctx,
			&id,
			input,
		)
		.await
	}
	.await;
	// Not audited, as in TS: mail logs the send itself.
	call.respond::<SuccessResponse>(result)
}
