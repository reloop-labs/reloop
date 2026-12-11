//! `POST /v1/{id}/versions`: save a draft or publish.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
};
use serde_json::Value;

use super::super::{Call, organization_id};
use crate::{
	audit::{self, RequestInfo},
	db::{self, NewVersion, TemplatePatch},
	errors,
	models::{CreateVersionBody, CreatedVersionResponse, VersionResponse},
	state::AppState,
	thumbnail_calls, validate,
	variables::variables_for_content,
};

/// Create a new template version
///
/// Saves a snapshot of the current template content as a new version
#[utoipa::path(
	post,
	path = "/v1/{id}/versions",
	tag = "Templates",
	operation_id = "postApiTemplateV1ByIdVersions",
	params(("id" = String, Path, description = "Template ID")),
	request_body = CreateVersionBody,
	responses(
		(status = 200, body = CreatedVersionResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_version(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::version_body(body.as_ref())?;
		create(&state, &ctx, &id, input).await
	}
	.await;
	call.respond_audited(&audit::TEMPLATE_VERSION, "created", result)
}

/// JS `a ?? b` for the version's sender fields: the body's value, else the
/// template's.
fn or_template<'a>(body: Option<&'a str>, template: Option<&'a str>) -> Option<&'a str> {
	body.or(template)
}

async fn create(
	state: &AppState,
	ctx: &AuthContext,
	template_id: &str,
	body: CreateVersionBody,
) -> ApiResult<CreatedVersionResponse> {
	validate::path_id("id", template_id)?;
	let organization_id = organization_id(ctx);
	let internal = |error: sqlx::Error| ApiError::internal(error);
	let is_major = body.is_major.unwrap_or(false);

	let mut tx = state.db.begin().await.map_err(internal)?;
	let existing = db::lock_template(&mut tx, template_id, organization_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::not_found(template_id))?;
	let (next_version, published, drafts) = db::version_counts(&mut tx, template_id)
		.await
		.map_err(internal)?;

	let (draft_number, publish_number) = if is_major {
		(None, Some(published + 1))
	} else {
		(Some(drafts + 1), None)
	};
	let name = match body.name.as_deref() {
		Some(name) if !name.is_empty() => name.to_string(),
		_ => match (publish_number, draft_number) {
			(Some(n), _) => format!("v{n}"),
			(_, n) => format!("Draft {}", n.unwrap_or(1)),
		},
	};

	// Explicit variables are stored as given; otherwise they come from the
	// content, keeping the template's settings for known names.
	let variables: Vec<Value> = match &body.variables {
		Some(explicit) => explicit.iter().map(|v| v.to_value()).collect(),
		None => variables_for_content(&body.content, existing.variables.as_ref()),
	};
	let variables = Value::Array(variables);

	let row = db::insert_version(
		&mut tx,
		&NewVersion {
			template_id,
			version: next_version,
			name: &name,
			is_major,
			subject: or_template(body.subject.as_deref(), existing.subject.as_deref()),
			from_email: or_template(body.from_email.as_deref(), existing.from_email.as_deref()),
			reply_to: or_template(body.reply_to.as_deref(), existing.reply_to.as_deref()),
			preview_text: or_template(
				body.preview_text.as_deref(),
				existing.preview_text.as_deref(),
			),
			description: body.description.as_deref(),
			content: Value::Array(body.content),
			variables: variables.clone(),
			rendered_html: body.rendered_html.as_deref(),
			created_by_user_id: &ctx.user_id,
		},
	)
	.await
	.map_err(internal)?;

	// Variables (and, when publishing, status and version) back to the
	// parent, in the same transaction.
	let patch = TemplatePatch {
		variables: Some(variables),
		status: is_major.then_some("published"),
		current_version: is_major.then_some(next_version),
		..TemplatePatch::default()
	};
	db::update_template(&mut *tx, template_id, organization_id, &patch)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::create_failed(Some("Failed to create template version")))?;
	tx.commit().await.map_err(internal)?;

	if let Some(html) = body.rendered_html.as_deref()
		&& !reloop_service::scope::js_trim(html).is_empty()
	{
		thumbnail_calls::refresh(state, template_id, organization_id, html);
	}

	tracing::info!(
		template_id,
		version_id = %row.id,
		version = next_version,
		is_major,
		"Template version created successfully"
	);
	Ok(CreatedVersionResponse {
		version: VersionResponse::new(row, None),
		draft_number,
		publish_number,
	})
}
