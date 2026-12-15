//! `GET /v1/track/open/{token}` and `GET /v1/track/click/{token}`
//! (`routes/track/**`). Public (no auth), hidden from the OpenAPI document
//! (`hide: true`, tag `Tracking`).

pub mod click;
mod db;
pub mod open;

use std::{convert::Infallible, net::IpAddr};

use axum::{
	Router,
	extract::FromRequestParts,
	http::{HeaderMap, request::Parts},
	routing::get,
};
use serde_json::{Map, Value};

use crate::{state::AppState, tracking::engagement::EngagementContext};

/// Routes relative to the service prefix.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/track/open/{token}", get(open::track_open))
		.route("/v1/track/click/{token}", get(click::track_click))
}

/// What the controllers get from Elysia: `request.headers` and
/// `server.requestIP(request)` (the socket peer).
pub struct TrackRequest {
	pub headers: HeaderMap,
	pub socket_ip: Option<IpAddr>,
}

impl<S: Send + Sync> FromRequestParts<S> for TrackRequest {
	type Rejection = Infallible;

	async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
		Ok(Self {
			headers: parts.headers.clone(),
			socket_ip: reloop_service::middleware::client_ip::peer_ip(parts),
		})
	}
}

/// The context as a JSON object (TS key order), to spread into metadata.
fn context_fields(context: &EngagementContext) -> Map<String, Value> {
	match serde_json::to_value(context) {
		Ok(Value::Object(map)) => map,
		_ => Map::new(),
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use axum::{
		body::{Body, to_bytes},
		http::{Request, StatusCode, header},
	};
	use tower::ServiceExt;

	use super::*;
	use crate::{
		config::test_config,
		tracking::token::{TrackingPayload, encode_tracking_token},
	};

	fn app() -> Router {
		let state = crate::build_state(Arc::new(test_config())).unwrap();
		router().with_state(state)
	}

	async fn get(path: &str) -> axum::response::Response {
		app()
			.oneshot(Request::get(path).body(Body::empty()).unwrap())
			.await
			.unwrap()
	}

	#[tokio::test]
	async fn a_bad_open_token_still_gets_the_pixel() {
		let res = get("/v1/track/open/not-a-token").await;
		assert_eq!(res.status(), StatusCode::OK);
		assert_eq!(res.headers()[header::CONTENT_TYPE], "image/png");
		assert_eq!(
			res.headers()[header::CACHE_CONTROL],
			"no-cache, no-store, must-revalidate"
		);
		let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
		assert_eq!(&body[..8], b"\x89PNG\r\n\x1a\n");
		assert_eq!(body.len(), 68);
	}

	#[tokio::test]
	async fn a_bad_click_token_is_403() {
		let res = get("/v1/track/click/not-a-token").await;
		assert_eq!(res.status(), StatusCode::FORBIDDEN);
		let body: serde_json::Value =
			serde_json::from_slice(&to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap();
		assert_eq!(body["message"], "Invalid tracking signature");
		assert_eq!(
			body["why"],
			"The tracking link has been tampered with or is invalid"
		);
	}

	#[tokio::test]
	async fn an_untracked_click_redirects_without_touching_the_database() {
		let token = encode_tracking_token(
			&TrackingPayload {
				id: "log_1".into(),
				url: Some("https://example.com/a?x=1&y=é".into()),
				no_track: true,
			},
			&test_config().tracking_secret,
		);
		let res = get(&format!("/v1/track/click/{token}")).await;
		assert_eq!(res.status(), StatusCode::FOUND);
		assert_eq!(
			res.headers()[header::LOCATION].as_bytes(),
			"https://example.com/a?x=1&y=é".as_bytes()
		);
	}
}
