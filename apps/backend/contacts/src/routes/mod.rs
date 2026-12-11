//! HTTP handlers. Each module exposes `pub fn router() -> Router<AppState>`
//! (paths relative to where [`router`] mounts it, below) and its OpenAPI
//! operations with the public `/v1/...` paths: `pub fn openapi()` (contact,
//! suppression, channel, group, property) or a `#[derive(OpenApi)]` struct
//! (`export::ExportApi`, `preferences::PreferencesApi`). `app.rs` merges them.
//!
//! | Module | Mounted at | Example path in the module |
//! | --- | --- | --- |
//! | `contact`, `suppression`, `export` | `""` **and** `/v1` (legacy + versioned, like TS `contactRoutes` / `contactRoutesV1`) | `/create`, `/{contact_id}`, `/suppressions`, `/export` |
//! | `channel` | `/v1/channels` | `/create`, `/list`, `/{channel_id}` |
//! | `group` | `/v1/groups` | `/create`, `/{group_id}/contacts` |
//! | `property` | `/v1/properties` | `/create`, `/{contact_property_id}` |
//! | `preferences` | `/v1/preferences` | `/data`, `/one-click/{token}` |
//!
//! The legacy unversioned contact paths are not in the OpenAPI document.

pub mod channel;
pub mod contact;
pub mod export;
pub mod group;
pub mod landing;
pub mod preferences;
pub mod property;
pub mod suppression;

use axum::Router;

use crate::state::AppState;

/// Contact routes, served both unversioned and under `/v1`.
fn contact_routes() -> Router<AppState> {
	contact::router()
		.merge(suppression::router())
		.merge(export::router())
}

/// Every API route, relative to [`crate::app::PREFIX`].
pub fn router() -> Router<AppState> {
	Router::new()
		.merge(contact_routes())
		.nest("/v1", contact_routes())
		.nest("/v1/channels", channel::router())
		.nest("/v1/groups", group::router())
		.nest("/v1/properties", property::router())
		.nest("/v1/preferences", preferences::router())
}
