//! Serves a service's OpenAPI document at `<prefix>/openapi/json` and a
//! Scalar reference UI at `<prefix>/openapi`, the paths `@elysiajs/openapi`
//! uses. The public API reference is generated from these documents.

use std::sync::Arc;

use axum::{
	Json, Router,
	response::{Html, IntoResponse},
	routing::get,
};
use utoipa::{
	Modify,
	openapi::{
		OpenApi,
		security::{ApiKey, ApiKeyValue, SecurityScheme},
	},
};

/// Adds the `apiKey` (`x-api-key` header) security scheme every service declares.
pub struct ApiKeySecurity;

impl Modify for ApiKeySecurity {
	fn modify(&self, openapi: &mut OpenApi) {
		let components = openapi.components.get_or_insert_with(Default::default);
		components.add_security_scheme(
			"apiKey",
			SecurityScheme::ApiKey(ApiKey::Header(ApiKeyValue::new("x-api-key"))),
		);
	}
}

pub fn routes<S: Clone + Send + Sync + 'static>(prefix: &str, spec: OpenApi) -> Router<S> {
	let spec = Arc::new(spec);
	let title = spec.info.title.clone();
	let html = format!(
		r#"<!doctype html>
<html>
<head>
<title>{title}</title>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
</head>
<body>
<script id="api-reference" data-url="{prefix}/openapi/json"></script>
<script src="https://cdn.jsdelivr.net/npm/@scalar/api-reference"></script>
</body>
</html>"#
	);
	Router::new()
		.route(
			"/openapi/json",
			get(move || async move { Json(spec.as_ref().clone()).into_response() }),
		)
		.route("/openapi", get(move || async move { Html(html.clone()) }))
}
