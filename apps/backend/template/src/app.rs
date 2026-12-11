//! The route table and the OpenAPI document. `AppState` is in `state.rs`.

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, post},
};
use reloop_service::openapi::ApiKeySecurity;
use utoipa::OpenApi;

use crate::{
	collab,
	models::{
		CreateTemplateBody, CreateVersionBody, CreatedVersionResponse, DeleteTemplateResponse,
		SuccessResponse, TemplateListResponse, TemplateResponse, TemplateStatus, TemplateVariable,
		TestTemplateBody, UpdateTemplateBody, VariableType, VersionAuthor, VersionResponse,
	},
	render, routes,
	state::AppState,
	validate::LARGE_BODY_LIMIT,
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/template";

#[derive(OpenApi)]
#[openapi(
	info(title = "Template Service"),
	paths(
		routes::template::create::create_template,
		routes::template::list::list_templates,
		routes::template::get::get_template,
		routes::template::get_by_slug::get_template_by_slug,
		routes::template::update::update_template,
		routes::template::delete::delete_template,
		routes::template::duplicate::duplicate_template,
		routes::template::test_send::test_template,
		routes::template::versions::list::list_versions,
		routes::template::versions::create::create_version,
		routes::template::versions::delete::delete_version,
		routes::template::versions::restore::restore_version,
		render::routes::html_to_image,
		render::routes::get_thumbnail,
	),
	components(schemas(
		TemplateResponse,
		TemplateListResponse,
		TemplateStatus,
		TemplateVariable,
		VariableType,
		VersionResponse,
		VersionAuthor,
		CreatedVersionResponse,
		CreateTemplateBody,
		UpdateTemplateBody,
		CreateVersionBody,
		TestTemplateBody,
		DeleteTemplateResponse,
		SuccessResponse,
		render::routes::HtmlToImageBody,
	)),
	modifiers(&ApiKeySecurity),
	tags((name = "Templates"))
)]
struct ApiDoc;

/// The OpenAPI document, with paths under [`PREFIX`].
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.merge(routes::ai::AiApiDoc::openapi());
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, item)| (format!("{PREFIX}{path}"), item))
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`].
///
/// Static segments win over `{id}` in axum regardless of order, so
/// `/v1/list`, `/v1/create` and `/v1/html-to-image` never reach the id
/// routes (Elysia needed them registered first).
pub fn router() -> Router<AppState> {
	use routes::{landing, template as t};

	// Create, update, versions and test sends carry the editor document
	// and composed HTML; the rest keep axum's 2 MB default.
	let large_body = || DefaultBodyLimit::max(LARGE_BODY_LIMIT);
	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route(
			"/v1/create",
			post(t::create::create_template).layer(large_body()),
		)
		.route("/v1/list", get(t::list::list_templates))
		.route("/v1/slug/{slug}", get(t::get_by_slug::get_template_by_slug))
		.route(
			"/v1/{id}",
			get(t::get::get_template)
				.merge(axum::routing::put(t::update::update_template).layer(large_body()))
				.delete(t::delete::delete_template),
		)
		.route("/v1/{id}/duplicate", post(t::duplicate::duplicate_template))
		.route(
			"/v1/{id}/test",
			post(t::test_send::test_template).layer(large_body()),
		)
		.route(
			"/v1/{id}/versions",
			get(t::versions::list::list_versions)
				.merge(post(t::versions::create::create_version).layer(large_body())),
		)
		.route(
			"/v1/{id}/versions/{versionId}",
			axum::routing::delete(t::versions::delete::delete_version),
		)
		.route(
			"/v1/{id}/versions/{versionId}/restore",
			post(t::versions::restore::restore_version),
		)
		.merge(render::router())
		.merge(routes::ai::router())
		.merge(collab::router())
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn openapi_has_every_route_with_elysia_operation_ids() {
		let spec = openapi();
		let ids: Vec<String> = spec
			.paths
			.paths
			.values()
			.flat_map(|item| {
				[&item.get, &item.post, &item.put, &item.delete]
					.into_iter()
					.flatten()
					.filter_map(|op| op.operation_id.clone())
			})
			.collect();
		for id in [
			"postApiTemplateV1Create",
			"getApiTemplateV1List",
			"getApiTemplateV1ById",
			"getApiTemplateV1SlugBySlug",
			"putApiTemplateV1ById",
			"deleteApiTemplateV1ById",
			"postApiTemplateV1ByIdDuplicate",
			"postApiTemplateV1ByIdTest",
			"getApiTemplateV1ByIdVersions",
			"postApiTemplateV1ByIdVersions",
			"deleteApiTemplateV1ByIdVersionsByVersionId",
			"postApiTemplateV1ByIdVersionsByVersionIdRestore",
		] {
			assert!(ids.iter().any(|i| i == id), "missing {id}: {ids:?}");
		}
		assert!(spec.paths.paths.keys().all(|p| p.starts_with(PREFIX)));
		for item in spec.paths.paths.values() {
			for op in [&item.get, &item.post, &item.put, &item.delete]
				.into_iter()
				.flatten()
			{
				assert!(
					op.summary.is_some() && op.description.is_some(),
					"{:?}",
					op.operation_id
				);
			}
		}
	}
}
