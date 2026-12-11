//! `POST /v1/{id}/duplicate`: a draft copy, with its collaborative document.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext},
};

use super::{Call, organization_id, require_template};
use crate::{
	audit::{self, RequestInfo},
	db::{self, NewTemplate},
	doc_copy,
	models::TemplateResponse,
	state::AppState,
};

/// `name` is `varchar(255)`, counted in characters.
const NAME_MAX_CHARS: usize = 255;
const COPY_SUFFIX: &str = " (Copy)";

/// `"<name> (Copy)"`, shortening the original so it fits the column (the TS
/// service failed with a 500 for names near the limit).
pub fn copy_name(name: &str) -> String {
	let room = NAME_MAX_CHARS - COPY_SUFFIX.chars().count();
	let base: String = name.chars().take(room).collect();
	format!("{base}{COPY_SUFFIX}")
}

/// Duplicate template
///
/// Creates a copy of an existing template
#[utoipa::path(
	post,
	path = "/v1/{id}/duplicate",
	tag = "Templates",
	operation_id = "postApiTemplateV1ByIdDuplicate",
	params(("id" = String, Path, description = "Template ID")),
	responses(
		(status = 200, body = TemplateResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn duplicate_template(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = duplicate(&state, &ctx, &id).await;
	call.respond_audited(&audit::TEMPLATE, "duplicated", result)
}

async fn duplicate(state: &AppState, ctx: &AuthContext, id: &str) -> ApiResult<TemplateResponse> {
	let organization_id = organization_id(ctx);
	let original = require_template(&state.db, id, organization_id).await?;
	let name = copy_name(&original.name);
	// The columns TS copied: not the sender, reply-to or preview text.
	let row = db::insert_with_slug(
		&state.db,
		&NewTemplate {
			name: &name,
			description: original.description.as_deref(),
			subject: original.subject.as_deref(),
			from_email: None,
			reply_to: None,
			organization_id,
			created_by_user_id: &ctx.user_id,
			content: original.content.clone(),
			variables: original.variables.clone(),
			thumbnail_url: original.thumbnail_url.as_deref(),
			status: "draft",
		},
		None,
	)
	.await?;

	match doc_copy::copy(&state.redis, id, &row.id).await {
		Ok(true) => {
			tracing::info!(template_id = %row.id, from = id, "[duplicate] Duplicated Yjs document state")
		}
		Ok(false) => {}
		Err(error) => tracing::warn!(
			template_id = %row.id,
			from = id,
			error = %format!("{error:#}"),
			"[duplicate] Failed to duplicate Yjs document state"
		),
	}
	Ok(row.into())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn copy_names_fit_the_column() {
		assert_eq!(copy_name("Welcome"), "Welcome (Copy)");
		let long = "é".repeat(255);
		let copied = copy_name(&long);
		assert_eq!(copied.chars().count(), 255);
		assert!(copied.ends_with(" (Copy)"));
	}
}
