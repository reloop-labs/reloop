//! `PUT /v1/{id}`.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
	scope::js_trim,
};
use serde_json::Value;

use super::{Call, organization_id, require_template};
use crate::{
	audit::{self, RequestInfo},
	db::{self, TemplatePatch},
	errors,
	models::{TemplateResponse, UpdateTemplateBody},
	slug::{is_generated_slug_for, is_valid_template_slug},
	state::AppState,
	thumbnail_calls, validate,
	variables::{clean_variables, variables_for_content},
};

/// Update template
///
/// Updates template properties or draft content
#[utoipa::path(
	put,
	path = "/v1/{id}",
	tag = "Templates",
	operation_id = "putApiTemplateV1ById",
	params(("id" = String, Path, description = "Template ID")),
	request_body = UpdateTemplateBody,
	responses(
		(status = 200, body = TemplateResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::update_body(body.as_ref())?;
		update(&state, &ctx, &id, input).await
	}
	.await;
	call.respond_audited(&audit::TEMPLATE, "updated", result)
}

async fn update(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
	body: UpdateTemplateBody,
) -> ApiResult<TemplateResponse> {
	let organization_id = organization_id(ctx);
	let existing = require_template(&state.db, id, organization_id).await?;
	let internal = |error: sqlx::Error| ApiError::internal(error);

	// Looked up lazily, at most once: most updates need it nowhere.
	let mut published = PublishedCache::default();

	let mut slug = None;
	let mut follows_rename = false;
	if let Some(requested) = body.slug.as_deref() {
		let requested = js_trim(requested);
		if !is_valid_template_slug(requested) {
			return Err(errors::invalid_slug(requested));
		}
		if requested != existing.slug
			&& db::slug_taken(&state.db, organization_id, requested, Some(id))
				.await
				.map_err(internal)?
		{
			return Err(errors::slug_taken(requested));
		}
		slug = Some(requested.to_string());
	} else if let Some(name) = body.name.as_deref()
		&& js_trim(name) != existing.name
		&& is_generated_slug_for(&existing.slug, &existing.name)
		&& !published.get(state, id).await?
	{
		// Until first publish, an untouched slug follows renames so
		// "Untitled" → "Welcome email" doesn't leave `untitled-7` behind.
		// After that the slug is frozen: API callers may depend on it.
		slug = Some(
			db::unique_slug(&state.db, organization_id, name, Some(id))
				.await
				.map_err(internal)?,
		);
		follows_rename = true;
	}

	let variables = match (&body.content, body.variables) {
		(Some(content), None) => Some(variables_for_content(content, existing.variables.as_ref())),
		(_, Some(explicit)) => Some(clean_variables(
			explicit.iter().map(|v| v.to_value()).collect(),
		)),
		(None, None) => None,
	};

	let mut patch = TemplatePatch {
		// Stored as sent, like TS (only the comparison above trims).
		name: body.name,
		slug,
		description: body.description,
		subject: body.subject,
		from_email: body.from_email,
		reply_to: body.reply_to,
		preview_text: body.preview_text,
		content: body.content.map(Value::Array),
		variables: variables.map(Value::Array),
		status: body.status.map(|s| s.as_str()),
		current_version: None,
	};

	let updated = match db::update_template(&state.db, id, organization_id, &patch).await {
		Err(error) if db::is_slug_conflict(&error) => {
			if follows_rename {
				// A concurrent create took the generated slug: keep the old
				// one rather than failing the rename.
				patch.slug = None;
				db::update_template(&state.db, id, organization_id, &patch)
					.await
					.map_err(internal)?
			} else {
				return Err(errors::slug_taken(
					patch.slug.as_deref().unwrap_or_default(),
				));
			}
		}
		result => result.map_err(internal)?,
	};
	let row = updated.ok_or_else(|| errors::update_failed(id))?;

	// Without a published version the list thumbnail has nothing to render,
	// so draft edits drive it until the first publish.
	// The update is saved: a failed lookup skips the thumbnail, it never
	// fails the request.
	if let Some(html) = body.rendered_html.as_deref()
		&& !js_trim(html).is_empty()
	{
		match published.get(state, id).await {
			Ok(false) => thumbnail_calls::schedule_draft(state, id, organization_id, html),
			Ok(true) => {}
			Err(_) => tracing::warn!(template_id = id, "Skipped the draft thumbnail"),
		}
	}

	Ok(row.into())
}

/// `hasPublishedVersion`, remembered for the request.
#[derive(Default)]
struct PublishedCache(Option<bool>);

impl PublishedCache {
	async fn get(&mut self, state: &AppState, id: &str) -> ApiResult<bool> {
		if let Some(known) = self.0 {
			return Ok(known);
		}
		let known = db::has_published_version(&state.db, id)
			.await
			.map_err(ApiError::internal)?;
		self.0 = Some(known);
		Ok(known)
	}
}
