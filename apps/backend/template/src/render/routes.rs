//! `POST /v1/html-to-image` and `GET /v1/{id}/thumbnail`.

use axum::{
	body::{Body, Bytes},
	extract::{Path, State},
	http::{StatusCode, header},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	error::{ApiErrorBody, ApiFieldError},
};
use serde::Deserialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::{
	config::{MAX_SCALE, MAX_WIDTH, MIN_SCALE, MIN_WIDTH},
	request::{RenderInput, parse_render_request},
	thumbnail::Target,
};
use crate::state::AppState;

/// Body of `POST /v1/html-to-image`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct HtmlToImageBody {
	/// Email HTML: a full document or a fragment (wrapped in a `width`-px
	/// page). At most 1,000,000 bytes.
	#[schema(min_length = 1)]
	pub html: String,
	/// CSS width in px (default 640).
	#[schema(minimum = 200, maximum = 2000)]
	pub width: Option<f64>,
	/// `png` (default), `jpeg` or `webp`.
	#[schema(pattern = "^(png|jpeg|webp)$")]
	pub format: Option<String>,
	/// 1–100, for jpeg and webp (default 80).
	#[schema(minimum = 1, maximum = 100)]
	pub quality: Option<f64>,
	/// Device scale factor, 1–3 (default 2).
	#[schema(minimum = 1, maximum = 3)]
	pub scale: Option<f64>,
}

/// Convert HTML to an image
///
/// Renders email HTML in a headless browser and returns a PNG, JPEG, or WebP of the full document. Use this to generate template thumbnails from saved `renderedHtml`.
#[utoipa::path(
	post,
	path = "/v1/html-to-image",
	tag = "Templates",
	operation_id = "postApiTemplateV1Html-to-image",
	request_body = HtmlToImageBody,
	responses(
		(status = 200, description = "The image", content_type = "image/png"),
		(status = 400, body = ApiErrorBody),
		(status = 401, body = ApiErrorBody),
		(status = 403, body = ApiErrorBody),
		(status = 422, body = ApiErrorBody),
		(status = 429, body = ApiErrorBody),
		(status = 500, body = ApiErrorBody),
		(status = 503, body = ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn html_to_image(
	State(state): State<AppState>,
	Auth(_ctx): Auth,
	body: Bytes,
) -> ApiResult<Response> {
	let body = parse_body(&body)?;
	let request = parse_render_request(RenderInput {
		html: Some(&body.html),
		width: body.width,
		format: body.format.as_deref(),
		quality: body.quality,
		scale: body.scale,
	})?;
	let bytes = state.render.renderer.render(&request).await?;
	Ok((
		[
			(
				header::CONTENT_TYPE,
				request.format.content_type().to_string(),
			),
			(header::CACHE_CONTROL, "no-store".to_string()),
			(
				header::CONTENT_DISPOSITION,
				format!("inline; filename=\"template.{}\"", request.format.as_str()),
			),
		],
		Body::from(bytes),
	)
		.into_response())
}

/// Get template thumbnail
///
/// Returns a PNG preview of the latest saved template HTML. Generates and stores the image on first request.
#[utoipa::path(
	get,
	path = "/v1/{id}/thumbnail",
	tag = "Templates",
	operation_id = "getApiTemplateV1ByIdThumbnail",
	params(("id" = String, Path, description = "Template ID")),
	responses(
		(status = 200, description = "The thumbnail", content_type = "image/png"),
		(status = 302, description = "Redirect to the stored thumbnail"),
		(status = 400, body = ApiErrorBody),
		(status = 401, body = ApiErrorBody),
		(status = 403, body = ApiErrorBody),
		(status = 404, body = ApiErrorBody),
		(status = 429, body = ApiErrorBody),
		(status = 500, body = ApiErrorBody),
		(status = 503, body = ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_thumbnail(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(id): Path<String>,
) -> ApiResult<Response> {
	crate::validate::path_id("id", &id)?;
	let organization_id = ctx.organization_id.unwrap_or_default();
	let result = state
		.render
		.thumbnails
		.resolve(Target {
			template_id: id,
			organization_id,
		})
		.await?;

	if let Some(url) = result.url.as_deref()
		&& result.bytes.is_empty()
	{
		// `Response.redirect(url, 302)`.
		return Ok((StatusCode::FOUND, [(header::LOCATION, url.to_string())]).into_response());
	}
	let cache = if result.url.is_some() {
		"public, max-age=300"
	} else {
		"private, no-store"
	};
	Ok((
		[
			(header::CONTENT_TYPE, "image/png"),
			(header::CACHE_CONTROL, cache),
		],
		Body::from(result.bytes),
	)
		.into_response())
}

/// The TypeBox schema of the TS route, as a 422 like the rest of the
/// service; `parse_render_request` then applies the TS 400s.
fn parse_body(body: &[u8]) -> ApiResult<HtmlToImageBody> {
	let value: Value = serde_json::from_slice(body).map_err(|_| ApiError::malformed_body())?;
	if !value.is_object() {
		return Err(invalid("/", "expected a JSON object"));
	}
	let parsed: HtmlToImageBody = serde_path_to_error::deserialize(&value).map_err(|error| {
		let message = error.inner().to_string();
		let path = if message.starts_with("missing field `html`") {
			"/html".to_string()
		} else {
			format!("/{}", error.path()).replace("/.", "/")
		};
		invalid(&path, &message)
	})?;

	let mut problems = Vec::new();
	if parsed.html.is_empty() {
		problems.push(field("/html", "must be at least 1 character"));
	}
	if parsed
		.width
		.is_some_and(|w| !(MIN_WIDTH..=MAX_WIDTH).contains(&w))
	{
		problems.push(field("/width", "must be between 200 and 2000"));
	}
	if parsed
		.format
		.as_deref()
		.is_some_and(|f| !matches!(f, "png" | "jpeg" | "webp"))
	{
		problems.push(field("/format", "must be png, jpeg or webp"));
	}
	if parsed.quality.is_some_and(|q| !(1.0..=100.0).contains(&q)) {
		problems.push(field("/quality", "must be between 1 and 100"));
	}
	if parsed
		.scale
		.is_some_and(|s| !(MIN_SCALE..=MAX_SCALE).contains(&s))
	{
		problems.push(field("/scale", "must be between 1 and 3"));
	}
	if problems.is_empty() {
		Ok(parsed)
	} else {
		Err(ApiError::validation("body", problems))
	}
}

fn field(path: &str, message: &str) -> ApiFieldError {
	ApiFieldError {
		path: path.into(),
		message: message.into(),
	}
}

fn invalid(path: &str, message: &str) -> ApiError {
	ApiError::validation("body", vec![field(path, message)])
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn body_schema_matches_the_ts_route() {
		let ok = parse_body(br#"{"html":"<p>x</p>","width":600,"format":"jpeg","quality":50,"scale":1.5,"extra":1}"#)
			.unwrap();
		assert_eq!(ok.width, Some(600.0));

		for (body, path) in [
			(&br#"{}"#[..], "/html"),
			(br#"{"html":""}"#, "/html"),
			(br#"{"html":"x","width":100}"#, "/width"),
			(br#"{"html":"x","format":"PNG"}"#, "/format"),
			(br#"{"html":"x","quality":0}"#, "/quality"),
			(br#"{"html":"x","scale":4}"#, "/scale"),
			(br#"{"html":5}"#, "/html"),
			(br#"[1]"#, "/"),
		] {
			let error = parse_body(body).unwrap_err();
			assert_eq!(error.status, 422, "{}", String::from_utf8_lossy(body));
			let errors = error.body.errors.clone().unwrap_or_default();
			assert_eq!(errors[0].path, path, "{}", String::from_utf8_lossy(body));
		}
		assert_eq!(parse_body(b"not json").unwrap_err().status, 400);
	}

	#[test]
	fn whitespace_html_passes_the_schema_then_gets_the_ts_400() {
		let body = parse_body(br#"{"html":"   "}"#).unwrap();
		let error = parse_render_request(RenderInput {
			html: Some(&body.html),
			..RenderInput::default()
		})
		.unwrap_err();
		assert_eq!(error.status, 400);
		assert_eq!(error.body.message, "HTML is required");
	}
}
