//! Assembles a service the way every Bun service is assembled: routes under
//! `/api/<service>`, the shared middleware, `ApiError` 404s, and graceful
//! shutdown.

use std::{net::SocketAddr, sync::Arc};

use axum::{
	Router, ServiceExt,
	extract::{OriginalUri, Request},
	http::Method,
	middleware::{from_fn, from_fn_with_state},
	response::IntoResponse,
};
use tokio::net::TcpListener;
use tower::{Layer, util::MapRequest};
use tower_http::normalize_path::{NormalizePath, NormalizePathLayer};

use crate::{
	error::ApiError,
	middleware::{
		rate_limit::{RateLimit, rate_limit},
		request_log::request_log,
		secure_headers::secure_headers,
		user_agent::require_user_agent,
	},
};

async fn not_found(method: Method, request: Request) -> impl IntoResponse {
	ApiError::route_not_found(method.as_str(), request.uri().path())
}

/// Nests `routes` under `prefix` and installs the shared middleware.
pub fn build<S: Clone + Send + Sync + 'static>(
	prefix: &str,
	routes: Router<S>,
	limiter: Arc<RateLimit>,
	state: S,
) -> Router {
	let routes = routes.route_layer(from_fn(require_user_agent));
	Router::new()
		.nest(prefix, routes)
		.fallback(not_found)
		.method_not_allowed_fallback(not_found)
		.layer(from_fn(request_log))
		.layer(from_fn_with_state(limiter, rate_limit))
		.layer(from_fn(secure_headers))
		.with_state(state)
}

async fn shutdown_signal() {
	let ctrl_c = async {
		let _ = tokio::signal::ctrl_c().await;
	};
	#[cfg(unix)]
	let terminate = async {
		if let Ok(mut signal) =
			tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
		{
			signal.recv().await;
		}
	};
	#[cfg(not(unix))]
	let terminate = std::future::pending::<()>();
	tokio::select! {
		() = ctrl_c => {},
		() = terminate => {},
	}
}

/// Records the URI as the client sent it, before trailing slashes are
/// trimmed, so handlers that report the request URL (`OriginalUri`, which
/// axum only sets when absent) match what the Bun services reported.
fn keep_original_uri(mut request: Request) -> Request {
	let uri = request.uri().clone();
	request.extensions_mut().insert(OriginalUri(uri));
	request
}

/// `app` with trailing slashes trimmed, as in Elysia, and the URI as sent
/// kept in `OriginalUri`.
fn normalized(app: Router) -> MapRequest<NormalizePath<Router>, fn(Request) -> Request> {
	tower::ServiceExt::map_request(
		NormalizePathLayer::trim_trailing_slash().layer(app),
		keep_original_uri as fn(Request) -> Request,
	)
}

/// Serves on all interfaces until SIGINT / SIGTERM. Trailing slashes are
/// ignored.
pub async fn serve(app: Router, port: u16) -> anyhow::Result<()> {
	let listener = TcpListener::bind(("0.0.0.0", port)).await?;
	axum::serve(
		listener,
		ServiceExt::<Request>::into_make_service_with_connect_info::<SocketAddr>(normalized(app)),
	)
	.with_graceful_shutdown(shutdown_signal())
	.await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use axum::{body::Body, routing::post};
	use tower::ServiceExt as _;

	use super::*;

	#[tokio::test]
	async fn nested_handlers_see_the_uri_as_sent() {
		let routes = Router::new().route(
			"/v1",
			post(|OriginalUri(uri): OriginalUri| async move { uri.to_string() }),
		);
		let app = normalized(Router::new().nest("/api/service", routes));
		for sent in ["/api/service/v1", "/api/service/v1/?a=1"] {
			let request = Request::post(sent).body(Body::empty()).unwrap();
			let response = app.clone().oneshot(request).await.unwrap();
			let body = axum::body::to_bytes(response.into_body(), usize::MAX)
				.await
				.unwrap();
			assert_eq!(body, sent);
		}
	}
}
