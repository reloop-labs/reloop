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
///
/// WebSocket routes (axum's `WebSocketUpgrade`) work through this and
/// [`build`]: the upgrade is an ordinary `GET` that passes every layer, and
/// its `101` gets the secure headers like any response. The global rate limit
/// and the request log see the upgrade request once, not the messages that
/// follow, and `require_user_agent` applies to it (browsers always send one).
/// On shutdown, graceful shutdown stops accepting connections but does not
/// wait for upgraded sockets; they are dropped when `main` returns. The
/// signal also fires [`crate::shutdown`], which ends SSE streams.
pub async fn serve(app: Router, port: u16) -> anyhow::Result<()> {
	let listener = TcpListener::bind(("0.0.0.0", port)).await?;
	serve_on(listener, app, async {
		shutdown_signal().await;
		// Ends SSE streams, so the graceful shutdown below can finish.
		crate::shutdown::trigger();
	})
	.await
}

async fn serve_on(
	listener: TcpListener,
	app: Router,
	shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
	axum::serve(
		listener,
		ServiceExt::<Request>::into_make_service_with_connect_info::<SocketAddr>(normalized(app)),
	)
	.with_graceful_shutdown(shutdown)
	.await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use axum::{
		body::Body,
		extract::ws::{Message, WebSocketUpgrade},
		routing::{get, post},
	};
	use futures_util::{SinkExt, StreamExt};
	use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};
	use tower::ServiceExt as _;

	use super::*;
	use crate::{cache::Redis, middleware::rate_limit::RateLimit};

	/// A real upgrade through `build`'s middleware and `serve`'s stack.
	/// Redis is unreachable, so the rate limiter fails open.
	#[tokio::test]
	async fn websocket_upgrades_pass_the_middleware() {
		let routes = Router::new().route(
			"/v1/ws",
			get(|ws: WebSocketUpgrade| async move {
				ws.on_upgrade(|mut socket| async move {
					while let Some(Ok(Message::Text(text))) = socket.recv().await {
						if socket.send(Message::Text(text)).await.is_err() {
							break;
						}
					}
				})
			}),
		);
		let limiter = RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap());
		let app = build("/api/test", routes, limiter, ());
		let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
		let server = tokio::spawn(serve_on(listener, app, async {
			let _ = stopped.await;
		}));

		let mut request = format!("ws://{addr}/api/test/v1/ws")
			.into_client_request()
			.unwrap();
		request
			.headers_mut()
			.insert("user-agent", "reloop-test/1.0".parse().unwrap());
		let (mut socket, response) = tokio_tungstenite::connect_async(request).await.unwrap();
		assert_eq!(response.status(), 101);
		assert_eq!(
			response
				.headers()
				.get("x-content-type-options")
				.map(|v| v.as_bytes()),
			Some(&b"nosniff"[..])
		);

		socket
			.send(tungstenite::Message::text("ping"))
			.await
			.unwrap();
		let echoed = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
			.await
			.expect("no echo")
			.expect("socket closed")
			.unwrap();
		assert_eq!(echoed.into_text().unwrap().as_str(), "ping");
		socket.close(None).await.unwrap();

		let _ = stop.send(());
		server.abort();
	}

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
