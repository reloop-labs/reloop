//! `POST /v1/create`.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext},
	scope::js_trim,
};
use serde_json::Value;

use super::{Call, organization_id};
use crate::{
	audit::{self, RequestInfo},
	db::{self, NewTemplate},
	errors,
	models::{CreateTemplateBody, TemplateResponse},
	state::AppState,
	validate,
	variables::variables_for_content,
};

/// Create a new template
///
/// Creates a new email template for the organization
#[utoipa::path(
	post,
	path = "/v1/create",
	tag = "Templates",
	operation_id = "postApiTemplateV1Create",
	request_body = CreateTemplateBody,
	responses(
		(status = 200, body = TemplateResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::create_body(body.as_ref())?;
		create(&state, &ctx, input).await
	}
	.await;
	call.respond_audited(&audit::TEMPLATE, "created", result)
}

async fn create(
	state: &AppState,
	ctx: &AuthContext,
	body: CreateTemplateBody,
) -> ApiResult<TemplateResponse> {
	let name = js_trim(&body.name);
	if name.is_empty() {
		return Err(errors::name_required());
	}
	// The schema already refused a slug that does not match the pattern.
	let slug = body
		.slug
		.as_deref()
		.map(js_trim)
		.filter(|slug| !slug.is_empty());
	let content = body.content.unwrap_or_default();
	let variables = variables_for_content(&content, None);
	let row = db::insert_with_slug(
		&state.db,
		&NewTemplate {
			name,
			description: body.description.as_deref(),
			subject: body.subject.as_deref(),
			from_email: body.from_email.as_deref(),
			reply_to: body.reply_to.as_deref(),
			organization_id: organization_id(ctx),
			created_by_user_id: &ctx.user_id,
			content: Value::Array(content),
			variables: Some(Value::Array(variables)),
			thumbnail_url: None,
			status: "draft",
		},
		slug,
	)
	.await?;
	Ok(row.into())
}
