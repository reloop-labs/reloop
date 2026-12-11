//! HTML-to-image rendering and template thumbnails.
//!
//! - [`browser`]: the hardened headless Chromium (no script, no network,
//!   bounded concurrency, pixel and time budgets, crash recovery).
//! - [`thumbnail`]: per-template thumbnails in S3, deduplicated and
//!   debounced.
//! - [`routes`]: `POST /v1/html-to-image`, `GET /v1/{id}/thumbnail`.
//!
//! The rest of the service uses it through `AppState::render`:
//! [`Render::schedule_draft_thumbnail`] after a draft autosave and
//! [`Render::refresh_thumbnail`] after a new version.

pub mod browser;
pub mod config;
mod db;
pub mod errors;
pub mod request;
pub mod routes;
pub mod thumbnail;

#[cfg(test)]
mod tests;

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, post},
};
use reloop_service::s3::S3Config;
use sqlx::PgPool;
use tokio::task::JoinHandle;

pub use self::{
	browser::Renderer,
	config::RenderConfig,
	thumbnail::{Target, Thumbnails},
};
use crate::state::AppState;

/// `html` may be 1 MB; JSON escaping can grow it up to 6x (`\u0000`).
const HTML_TO_IMAGE_BODY_LIMIT: usize = 8 * 1024 * 1024;

/// The renderer and thumbnails, shared through `AppState::render`. Cheap to
/// clone; building it does no I/O (Chromium starts in [`spawn`] or on the
/// first render).
#[derive(Clone)]
pub struct Render {
	pub renderer: Renderer,
	pub thumbnails: Thumbnails,
}

impl Render {
	/// From `CHROMIUM_PATH`, `HTML_TO_IMAGE_CONCURRENCY`,
	/// `CHROMIUM_NO_SANDBOX`, `CHROMIUM_REQUIRE_SANDBOX` and `S3_*`.
	pub fn from_env(db: PgPool) -> Self {
		let renderer = Renderer::new(RenderConfig::from_env());
		let thumbnails = Thumbnails::new(renderer.clone(), S3Config::from_env(), db);
		Self {
			renderer,
			thumbnails,
		}
	}

	/// After a draft autosave (`PUT /v1/{id}` with `renderedHtml`, while the
	/// template has no published version): render 5 s after the last save.
	pub fn schedule_draft_thumbnail(&self, template_id: &str, organization_id: &str, html: &str) {
		self.thumbnails
			.schedule_draft(target(template_id, organization_id), html.to_string());
	}

	/// After a new version with `renderedHtml`: render now, in the
	/// background; failures are logged.
	pub fn refresh_thumbnail(&self, template_id: &str, organization_id: &str, html: &str) {
		self.thumbnails
			.refresh_in_background(target(template_id, organization_id), html.to_string());
	}
}

fn target(template_id: &str, organization_id: &str) -> Target {
	Target {
		template_id: template_id.to_string(),
		organization_id: organization_id.to_string(),
	}
}

/// The render routes, relative to `/api/template` (`auth` on both). Add
/// `routes::html_to_image` and `routes::get_thumbnail` to the OpenAPI
/// document's paths.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/html-to-image",
			post(routes::html_to_image).layer(DefaultBodyLimit::max(HTML_TO_IMAGE_BODY_LIMIT)),
		)
		.route("/v1/{id}/thumbnail", get(routes::get_thumbnail))
}

/// Background work: warm Chromium at startup (as `warmHtmlToImageRenderer`)
/// and, once `shutdown` resolves, drop pending draft timers and close the
/// browser.
pub fn spawn(
	state: &AppState,
	shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<()> {
	let render = state.render.clone();
	let warm = render.renderer.clone();
	tokio::spawn(async move {
		let warming = tokio::spawn(async move { warm.warm().await });
		shutdown.await;
		warming.abort();
		render.thumbnails.close();
		render.renderer.close().await;
	})
}
