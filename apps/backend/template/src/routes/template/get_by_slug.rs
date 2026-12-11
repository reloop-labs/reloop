//! `GET /v1/slug/{slug}`.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiError, auth::Auth};

use super::{Call, organization_id};
use crate::{
	audit::RequestInfo, db, errors, models::TemplateResponse, slug::TEMPLATE_SLUG_MAX_LENGTH,
	state::AppState,
};

/// Get template by slug
///
/// Retrieves a single template by its organization-unique slug
#[utoipa::path(
	get,
	path = "/v1/slug/{slug}",
	tag = "Templates",
	operation_id = "getApiTemplateV1SlugBySlug",
	params(("slug" = String, Path, description = "Template slug, e.g. welcome-email")),
	responses(
		(status = 200, body = TemplateResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_template_by_slug(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(slug): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		// No stored slug is longer; don't echo an unbounded one back.
		if slug.len() > TEMPLATE_SLUG_MAX_LENGTH || slug.chars().any(char::is_control) {
			return Err(errors::slug_not_found(
				&slug
					.chars()
					.take(TEMPLATE_SLUG_MAX_LENGTH)
					.filter(|c| !c.is_control())
					.collect::<String>(),
			));
		}
		db::find_template_by_slug(&state.db, &slug, organization_id(&ctx))
			.await
			.map_err(ApiError::internal)?
			.map(TemplateResponse::from)
			.ok_or_else(|| errors::slug_not_found(&slug))
	}
	.await;
	call.respond(result)
}
