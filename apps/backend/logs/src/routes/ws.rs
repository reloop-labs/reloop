//! `GET /v1/ws`: live email-log updates for the dashboard.
//!
//! The upgrade is authenticated like any `auth` route (API key, session or
//! OAuth, with an active organization), so an unauthenticated handshake is a
//! 401 before any socket exists. The client joins its organization's room
//! and only ever receives that organization's updates.
//!
//! What keeps a socket in check:
//! - **Restricted API keys** are refused (403): updates cover every email of
//!   the organization, not only the key's senders.
//! - **Cross-site upgrades**: a cookie (session) upgrade must come from an
//!   allowed `Origin` (`WsConfig::allowed_origins`), so another site cannot
//!   open a socket with the user's cookies. API keys and Bearer tokens are
//!   not sent by browsers on their own, so they need no Origin.
//! - **Re-authentication**: every `WsConfig::reauth_interval` the upgrade's
//!   credentials are checked again; a revoked key, an ended session, a
//!   member who left or a changed active organization closes it with 1008.
//! - **Size and count**: frames and messages are capped at 64 KiB before
//!   being buffered, and each organization and client may only hold so many
//!   sockets (429 on the upgrade past that).
//!
//! Server messages: `{"type":"ready","userId","organizationId"}` on connect,
//! `{"type":"email_log_updated","data":{...}}` per update,
//! `{"type":"pong"}` for a `{"type":"ping"}`, and
//! `{"type":"error","message":"Invalid message"}` for anything else.

use std::time::Duration;

use axum::{
	extract::{
		State,
		ws::{
			CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade,
			rejection::WebSocketUpgradeRejection,
		},
	},
	http::{HeaderMap, header},
	response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt, stream::SplitSink};
use reloop_service::{
	ApiError, ApiResult,
	auth::{AuthContext, AuthType},
};
use serde_json::{Value, json};
use tokio::{sync::mpsc, time::Instant};

use crate::{
	app::AppState,
	config::WsConfig,
	errors,
	live::{CLIENT_QUEUE, Full, Membership, SocketLimits},
	scope,
};

/// Close code for a connection whose credentials no longer hold (policy
/// violation).
pub const UNAUTHORIZED_CLOSE: u16 = 1008;
/// Clients send small pings every 30 s; nothing larger is expected. Applied
/// to frames too, so an oversized frame is refused before it is buffered.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// A connection that sends nothing for this long is closed (Bun's default
/// `idleTimeout`); the dashboard pings every 30 s.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// A client that does not read for this long is dropped, so a stalled
/// socket cannot hold the connection task.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

fn wants_websocket(headers: &HeaderMap) -> bool {
	headers
		.get(header::UPGRADE)
		.and_then(|value| value.to_str().ok())
		.is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// The upgrade. Documented in `app.rs` as the TypeScript document had it
/// (a `ws` operation), since OpenAPI has no WebSocket method.
pub async fn logs_ws(
	State(state): State<AppState>,
	headers: HeaderMap,
	upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
	// Without `Upgrade: websocket` this is a plain GET (no auth, like TS).
	if !wants_websocket(&headers) {
		return errors::upgrade_required().into_response();
	}
	let ctx = match authorize(&state, &headers).await {
		Ok(ctx) => ctx,
		Err(error) => return error.into_response(),
	};
	if let Err(error) = check_origin(&state.config.ws, &ctx, &headers) {
		return error.into_response();
	}
	let upgrade = match upgrade {
		Ok(upgrade) => upgrade,
		Err(rejection) => return rejection.into_response(),
	};

	// The slot is taken before upgrading, so a full organization or client
	// gets a 429 instead of a socket.
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let (sender, outbox) = mpsc::channel::<Utf8Bytes>(CLIENT_QUEUE);
	let limits = SocketLimits {
		per_organization: state.config.ws.max_per_organization,
		per_client: state.config.ws.max_per_client,
	};
	let membership = match state
		.live
		.join(&organization_id, &client_identity(&ctx), sender, limits)
	{
		Ok(membership) => membership,
		Err(Full::Organization(limit)) => {
			return errors::too_many_sockets(limit, "organization").into_response();
		}
		Err(Full::Client(limit)) => {
			return errors::too_many_sockets(limit, "API key or user").into_response();
		}
	};

	let session = Session {
		state,
		headers,
		ctx,
		organization_id,
		membership,
		outbox,
	};
	upgrade
		.max_frame_size(MAX_MESSAGE_BYTES)
		.max_message_size(MAX_MESSAGE_BYTES)
		.on_upgrade(move |socket| session.run(socket))
}

/// The upgrade's auth check, also re-run on the open socket: an `auth`
/// caller (with an active organization) whose API key is not restricted.
async fn authorize(state: &AppState, headers: &HeaderMap) -> ApiResult<AuthContext> {
	let ctx = state
		.auth
		.auth(headers)
		.await
		.ok_or_else(ApiError::unauthenticated)?;
	scope::require_full_access(&state.db, &ctx, "the live email feed").await?;
	Ok(ctx)
}

/// A session cookie is sent by the browser on any site's upgrade, so it
/// only counts from our own origins. Other credentials need no Origin.
fn check_origin(ws: &WsConfig, ctx: &AuthContext, headers: &HeaderMap) -> ApiResult<()> {
	if ctx.auth_type != AuthType::Session {
		return Ok(());
	}
	let origin = headers
		.get(header::ORIGIN)
		.and_then(|value| value.to_str().ok());
	match origin {
		Some(origin) if ws.allows_origin(origin) => Ok(()),
		_ => Err(errors::websocket_origin_not_allowed()),
	}
}

/// Who a socket counts against: the API key, else the user.
fn client_identity(ctx: &AuthContext) -> String {
	match &ctx.api_key_id {
		Some(api_key_id) => format!("key:{api_key_id}"),
		None => format!("user:{}", ctx.user_id),
	}
}

/// Whether a re-check still lets the socket stay open: the same
/// credentials must still authenticate, for the same organization.
fn still_authorized(organization_id: &str, recheck: &ApiResult<AuthContext>) -> bool {
	matches!(recheck, Ok(ctx) if ctx.organization_id.as_deref() == Some(organization_id))
}

/// What the server answers a client message with.
pub fn reply(message: &Message) -> Option<Value> {
	let text = match message {
		Message::Text(text) => text.as_str(),
		Message::Binary(_) => "",
		// Ping / pong frames are answered by the protocol layer.
		Message::Ping(_) | Message::Pong(_) | Message::Close(_) => return None,
	};
	let is_ping = serde_json::from_str::<Value>(text)
		.ok()
		.is_some_and(|value| value.get("type").and_then(Value::as_str) == Some("ping"));
	Some(if is_ping {
		json!({ "type": "pong" })
	} else {
		json!({ "type": "error", "message": "Invalid message" })
	})
}

fn text(value: &Value) -> Message {
	Message::Text(Utf8Bytes::from(value.to_string()))
}

type Sink = SplitSink<WebSocket, Message>;

/// Sends one message; `false` when the client is gone or not reading.
async fn send(sink: &mut Sink, message: Message) -> bool {
	matches!(
		tokio::time::timeout(SEND_TIMEOUT, sink.send(message)).await,
		Ok(Ok(()))
	)
}

/// One open socket.
struct Session {
	state: AppState,
	/// The upgrade request's headers, whose credentials are re-checked.
	headers: HeaderMap,
	ctx: AuthContext,
	organization_id: String,
	/// Leaves the room when the session ends.
	membership: Membership,
	outbox: mpsc::Receiver<Utf8Bytes>,
}

impl Session {
	async fn run(mut self, socket: WebSocket) {
		let (mut sink, mut stream) = socket.split();
		let organization_id = self.organization_id.as_str();
		let user_id = self.ctx.user_id.as_str();
		tracing::info!(organization_id, user_id, "Logs WebSocket client connected");

		let ready =
			json!({ "type": "ready", "userId": user_id, "organizationId": organization_id });
		let every = self.state.config.ws.reauth_interval;
		let mut reauth = tokio::time::interval_at(Instant::now() + every, every);
		let mut idle_deadline = Instant::now() + IDLE_TIMEOUT;

		let mut open = send(&mut sink, text(&ready)).await;
		while open {
			tokio::select! {
				incoming = stream.next() => {
					// Closed, broken, or a frame over the size limit.
					let Some(Ok(message)) = incoming else { break };
					if matches!(message, Message::Close(_)) {
						break;
					}
					idle_deadline = Instant::now() + IDLE_TIMEOUT;
					if let Some(answer) = reply(&message) {
						open = send(&mut sink, text(&answer)).await;
					}
				}
				Some(update) = self.outbox.recv() => {
					open = send(&mut sink, Message::Text(update)).await;
				}
				_ = reauth.tick() => {
					let recheck = authorize(&self.state, &self.headers).await;
					if !still_authorized(organization_id, &recheck) {
						tracing::info!(organization_id, user_id, "Logs WebSocket credentials no longer valid; closing");
						let close = CloseFrame {
							code: UNAUTHORIZED_CLOSE,
							reason: Utf8Bytes::from_static("Unauthorized"),
						};
						send(&mut sink, Message::Close(Some(close))).await;
						break;
					}
				}
				_ = tokio::time::sleep_until(idle_deadline) => break,
			}
		}

		drop(self.membership);
		tracing::info!(
			organization_id,
			user_id,
			"Logs WebSocket client disconnected"
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn answers_pings_and_rejects_everything_else() {
		let text = |s: &'static str| Message::Text(Utf8Bytes::from_static(s));
		assert_eq!(
			reply(&text(r#"{"type":"ping"}"#)),
			Some(json!({"type": "pong"}))
		);
		for invalid in [r#"{"type":"subscribe"}"#, "ping", "[1]", r#""ping""#, ""] {
			assert_eq!(
				reply(&text(invalid)),
				Some(json!({"type": "error", "message": "Invalid message"})),
				"{invalid}"
			);
		}
		assert_eq!(
			reply(&Message::Binary(br#"{"type":"ping"}"#.to_vec().into())),
			Some(json!({"type": "error", "message": "Invalid message"}))
		);
		assert_eq!(reply(&Message::Ping(Vec::new().into())), None);
	}

	#[test]
	fn only_upgrade_websocket_counts() {
		let mut headers = HeaderMap::new();
		assert!(!wants_websocket(&headers));
		headers.insert(header::UPGRADE, "WebSocket".parse().unwrap());
		assert!(wants_websocket(&headers));
		headers.insert(header::UPGRADE, "h2c".parse().unwrap());
		assert!(!wants_websocket(&headers));
	}

	fn ctx(auth_type: AuthType, organization_id: &str) -> AuthContext {
		AuthContext {
			user_id: "user_1".into(),
			organization_id: Some(organization_id.into()),
			platform_role: None,
			auth_type,
			api_key_id: (auth_type == AuthType::Apikey).then(|| "key_1".to_string()),
		}
	}

	#[test]
	fn a_socket_stays_open_only_for_the_same_organization() {
		assert!(still_authorized(
			"org_1",
			&Ok(ctx(AuthType::Session, "org_1"))
		));
		// Switched the active organization in another tab.
		assert!(!still_authorized(
			"org_1",
			&Ok(ctx(AuthType::Session, "org_2"))
		));
		// Revoked key, ended session, or now restricted.
		assert!(!still_authorized(
			"org_1",
			&Err(ApiError::unauthenticated())
		));
		assert!(!still_authorized(
			"org_1",
			&Err(errors::restricted_api_key("x"))
		));
	}

	#[test]
	fn cookie_upgrades_need_one_of_our_origins() {
		let ws = WsConfig {
			allowed_origins: vec!["https://reloop.sh".into()],
			max_per_organization: 1,
			max_per_client: 1,
			reauth_interval: Duration::from_secs(60),
		};
		let with_origin = |origin: Option<&str>| {
			let mut headers = HeaderMap::new();
			if let Some(origin) = origin {
				headers.insert(header::ORIGIN, origin.parse().unwrap());
			}
			headers
		};
		let session = ctx(AuthType::Session, "org_1");
		assert!(check_origin(&ws, &session, &with_origin(Some("https://reloop.sh"))).is_ok());
		for refused in [None, Some("https://evil.test"), Some("null")] {
			let error = check_origin(&ws, &session, &with_origin(refused)).unwrap_err();
			assert_eq!(error.status, 403, "{refused:?}");
		}
		// API keys and OAuth tokens are never sent by a browser on its own.
		for auth_type in [AuthType::Apikey, AuthType::Oauth] {
			assert!(check_origin(&ws, &ctx(auth_type, "org_1"), &with_origin(None)).is_ok());
			assert!(
				check_origin(
					&ws,
					&ctx(auth_type, "org_1"),
					&with_origin(Some("https://evil.test"))
				)
				.is_ok()
			);
		}
	}

	#[test]
	fn sockets_count_against_the_key_or_the_user() {
		assert_eq!(client_identity(&ctx(AuthType::Apikey, "o")), "key:key_1");
		assert_eq!(client_identity(&ctx(AuthType::Session, "o")), "user:user_1");
	}
}
