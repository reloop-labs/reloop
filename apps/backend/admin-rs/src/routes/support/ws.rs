//! `GET /v1/support/ws`: live support chat (`support.ws.ts`).
//!
//! The upgrade needs a support session (`AuthSupport`, 401) from an allowed
//! `Origin` (403 "WebSocket origin not allowed"): the session cookie rides
//! along on a cross-site handshake, so a foreign page must not get a socket.
//! Once open:
//! - a user holds at most [`MAX_SOCKETS_PER_USER`] sockets (past that the
//!   socket gets an error frame and closes with 1008);
//! - frames and messages are capped at [`MAX_PAYLOAD_BYTES`];
//! - every [`REAUTH_INTERVAL`] the upgrade's cookie is resolved again and the
//!   socket closes (1008) when idle for [`IDLE_TIMEOUT`], or when the session
//!   no longer matches ([`recheck`]);
//! - identity and role come from the upgrade, never from a client message;
//! - a customer's `send` counts against [`service::SEND_LIMIT`] (shared with
//!   REST); over it the client gets an error frame, and after
//!   [`MAX_LIMITED_SENDS`] of those the socket closes with 1008. TS had no
//!   limit, so one socket could flood the database, every admin's queue and
//!   the Slack webhook.
//!
//! Client messages: `join` / `leave` `{conversationId}`, `send`
//! `{conversationId, body}`, `join_lobby`, `leave_lobby` (admins). Server
//! messages: `ready`, `joined`, `left`, `lobby_joined`, `lobby_left`,
//! `message_created`, `conversation_updated` and `error` `{message}`.

use std::sync::Arc;

use axum::{
	extract::{
		State,
		ws::{
			Message, Utf8Bytes, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
		},
	},
	http::HeaderMap,
	response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use reloop_service::{
	ApiError,
	auth::support::{AuthSupport, SupportAuth},
	ws::{Liveness, Tick, WsConfig, close_message, send_within},
};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{
	hub::{
		IDLE_TIMEOUT, MAX_PAYLOAD_BYTES, REAUTH_INTERVAL, SupportClient, SupportSession,
		TRANSPORT_IDLE, recheck,
	},
	service::{self, NewMessage},
};
use crate::{models::SenderRole, request_origin::check_websocket_origin, state::AppState};

/// Sends over [`service::SEND_LIMIT`] a socket may make before it is closed
/// (1008): a client that keeps sending after the error frames is a script.
pub const MAX_LIMITED_SENDS: u32 = 5;

/// `WS_POLICY_VIOLATION`.
pub const POLICY_VIOLATION: u16 = reloop_service::ws::UNAUTHORIZED_CLOSE;

/// A client message (`parseClientMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
	Join {
		conversation_id: String,
	},
	Leave {
		conversation_id: String,
	},
	Send {
		conversation_id: String,
		body: String,
	},
	JoinLobby,
	LeaveLobby,
}

/// `parseClientMessage`: `None` for anything that is not one of the known
/// shapes (extra fields are ignored).
pub fn parse_client_message(raw: &str) -> Option<ClientMessage> {
	let data: Value = serde_json::from_str(raw).ok()?;
	let text = |key: &str| data.get(key).and_then(Value::as_str).map(str::to_string);
	match data.get("type")?.as_str()? {
		"join" => Some(ClientMessage::Join {
			conversation_id: text("conversationId")?,
		}),
		"leave" => Some(ClientMessage::Leave {
			conversation_id: text("conversationId")?,
		}),
		"send" => Some(ClientMessage::Send {
			conversation_id: text("conversationId")?,
			body: text("body")?,
		}),
		"join_lobby" => Some(ClientMessage::JoinLobby),
		"leave_lobby" => Some(ClientMessage::LeaveLobby),
		_ => None,
	}
}

fn ws_config() -> WsConfig {
	let mut config = WsConfig::with_origins([]);
	config.max_message_bytes = MAX_PAYLOAD_BYTES;
	config.reauth_interval = REAUTH_INTERVAL;
	config.idle_timeout = TRANSPORT_IDLE;
	config
}

fn error_frame(message: &str) -> Value {
	json!({ "type": "error", "message": message })
}

/// The upgrade. Not in the OpenAPI document, as in TS.
pub async fn support_ws(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
	headers: HeaderMap,
	upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
	if let Err(why) = check_websocket_origin(&headers, &state.allowed_origins) {
		return super::errors::origin_not_allowed(why).into_response();
	}
	let upgrade = match upgrade {
		Ok(upgrade) => upgrade,
		Err(rejection) => return rejection.into_response(),
	};
	let config = ws_config();
	config
		.limit(upgrade)
		.on_upgrade(move |socket| run(state, headers, auth, config, socket))
}

/// Sends a JSON frame; `false` when the client is gone or not reading.
async fn send_json(
	sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
	config: &WsConfig,
	value: &Value,
) -> bool {
	send_within(
		sink,
		Message::Text(Utf8Bytes::from(value.to_string())),
		config.send_timeout,
	)
	.await
}

async fn run(
	state: AppState,
	headers: HeaderMap,
	auth: SupportAuth,
	config: WsConfig,
	socket: WebSocket,
) {
	let (mut sink, mut stream) = socket.split();
	let session = SupportSession {
		user_id: auth.ctx.user_id.clone(),
		is_platform_admin: auth.is_platform_admin,
	};

	let Some(_slot) = state.support.sockets.try_add(&session.user_id) else {
		send_json(
			&mut sink,
			&config,
			&error_frame("Too many open support connections"),
		)
		.await;
		send_within(
			&mut sink,
			close_message(POLICY_VIOLATION, "Too many connections"),
			config.send_timeout,
		)
		.await;
		return;
	};

	let (client, mut outbox) = SupportClient::new(&session.user_id, session.is_platform_admin);
	if session.is_platform_admin {
		state.support.join_lobby(&client);
	}
	tracing::info!(
		user_id = %session.user_id,
		is_platform_admin = session.is_platform_admin,
		"[support-ws] Client connected"
	);

	let ready = json!({
		"type": "ready",
		"userId": session.user_id,
		"isPlatformAdmin": session.is_platform_admin,
	});
	let mut live = Liveness::new(&config);
	let mut last_message_at = Instant::now();
	let mut close: Option<&'static str> = None;
	let mut strikes = Strikes::default();
	let mut open = send_json(&mut sink, &config, &ready).await;
	while open {
		tokio::select! {
			incoming = stream.next() => {
				// Closed, broken, or a frame over the size limit.
				let Some(Ok(message)) = incoming else { break };
				live.touch();
				let text = match &message {
					Message::Close(_) => break,
					Message::Ping(_) | Message::Pong(_) => continue,
					Message::Text(text) => text.as_str(),
					Message::Binary(_) => "",
				};
				last_message_at = Instant::now();
				if handle(&state, &client, &session, text).await == Handled::Limited
					&& strikes.limited()
				{
					close = Some(RATE_LIMITED);
					break;
				}
			}
			Some(frame) = outbox.recv() => {
				open = send_within(&mut sink, Message::Text(Utf8Bytes::from(frame.to_string())), config.send_timeout).await;
			}
			tick = live.tick() => match tick {
				Tick::Ping => {
					open = send_within(&mut sink, Message::Ping(Default::default()), config.send_timeout).await;
				}
				Tick::Reauth => {
					let auth = state.auth.clone();
					let headers = &headers;
					close = recheck(&session, last_message_at.elapsed(), IDLE_TIMEOUT, || async move {
						Ok::<_, ApiError>(auth.auth_support(headers).await.map(|now| SupportSession {
							user_id: now.ctx.user_id,
							is_platform_admin: now.is_platform_admin,
						}))
					})
					.await;
					if close.is_some() {
						break;
					}
				}
				Tick::Idle => break,
				Tick::Shutdown => {
					close = Some("Server shutting down");
					break;
				}
			},
		}
	}

	state.support.remove_client(&client);
	if let Some(reason) = close {
		let code = if reason == "Server shutting down" {
			reloop_service::ws::GOING_AWAY_CLOSE
		} else {
			POLICY_VIOLATION
		};
		send_within(&mut sink, close_message(code, reason), config.send_timeout).await;
		tracing::info!(user_id = %session.user_id, reason, "[support-ws] Closed socket");
	}
	tracing::info!(user_id = %session.user_id, "[support-ws] Client disconnected");
}

/// Close reason for a socket that kept sending past the limit.
pub const RATE_LIMITED: &str = "Rate limit exceeded";

/// Limited sends on one socket.
#[derive(Debug, Default)]
struct Strikes(u32);

impl Strikes {
	/// Counts a limited send; `true` once the socket should close.
	fn limited(&mut self) -> bool {
		self.0 += 1;
		self.0 >= MAX_LIMITED_SENDS
	}
}

/// What [`handle`] did with a client message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Handled {
	Done,
	/// A `send` over [`service::SEND_LIMIT`], answered with an error frame.
	Limited,
}

/// One client message. Replies go through the client's queue, so they keep
/// their order with broadcasts.
async fn handle(
	state: &AppState,
	client: &Arc<SupportClient>,
	session: &SupportSession,
	text: &str,
) -> Handled {
	let Some(message) = parse_client_message(text) else {
		client.send(&error_frame("Invalid message"));
		return Handled::Done;
	};
	match message {
		ClientMessage::JoinLobby => {
			if !session.is_platform_admin {
				client.send(&error_frame("Admin privileges required for lobby"));
				return Handled::Done;
			}
			state.support.join_lobby(client);
			client.send(&json!({ "type": "lobby_joined" }));
		}
		ClientMessage::LeaveLobby => {
			state.support.leave_lobby(client);
			client.send(&json!({ "type": "lobby_left" }));
		}
		ClientMessage::Join { conversation_id } => {
			let access = match state.db.acquire().await {
				Ok(mut conn) => {
					service::conversation_access(
						&mut conn,
						&conversation_id,
						&session.user_id,
						session.is_platform_admin,
					)
					.await
				}
				Err(error) => Err(ApiError::internal(error)),
			};
			if !matches!(access, Ok(Some(_))) {
				client.send(&error_frame("Conversation not found or access denied"));
				return Handled::Done;
			}
			state.support.join_conversation(&conversation_id, client);
			client.send(&json!({ "type": "joined", "conversationId": conversation_id }));
		}
		ClientMessage::Leave { conversation_id } => {
			state.support.leave_conversation(&conversation_id, client);
			client.send(&json!({ "type": "left", "conversationId": conversation_id }));
		}
		ClientMessage::Send {
			conversation_id,
			body,
		} => {
			if let Some(limited) =
				service::check_send_limit(&state.redis, &session.user_id, session.is_platform_admin)
					.await
			{
				client.send(&error_frame(&service::send_limited_message(
					limited.retry_after,
				)));
				return Handled::Limited;
			}
			if let Err(error) = send(state, session, &conversation_id, &body).await {
				client.send(&error_frame(&error.body.message));
			}
		}
	}
	Handled::Done
}

async fn send(
	state: &AppState,
	session: &SupportSession,
	conversation_id: &str,
	body: &str,
) -> Result<(), ApiError> {
	let mut conn = state.db.acquire().await.map_err(ApiError::internal)?;
	let created = service::create_message(
		state,
		&mut conn,
		NewMessage {
			conversation_id,
			sender_user_id: &session.user_id,
			sender_role: if session.is_platform_admin {
				SenderRole::Admin
			} else {
				SenderRole::User
			},
			body,
			is_platform_admin: session.is_platform_admin,
		},
	)
	.await?;
	state
		.support
		.broadcast_conversation_update(super::hub::ConversationUpdate {
			conversation_id,
			conversation_for_admin: &created.conversation_for_admin,
			conversation_for_user: &created.conversation_for_user,
			message: Some(&created.message),
		});
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_the_known_client_messages() {
		assert_eq!(
			parse_client_message(r#"{"type":"join","conversationId":"scv_1"}"#),
			Some(ClientMessage::Join {
				conversation_id: "scv_1".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"leave","conversationId":"scv_1","x":1}"#),
			Some(ClientMessage::Leave {
				conversation_id: "scv_1".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"send","conversationId":"scv_1","body":"hi"}"#),
			Some(ClientMessage::Send {
				conversation_id: "scv_1".into(),
				body: "hi".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"join_lobby"}"#),
			Some(ClientMessage::JoinLobby)
		);
		assert_eq!(
			parse_client_message(r#"{"type":"leave_lobby"}"#),
			Some(ClientMessage::LeaveLobby)
		);
	}

	#[test]
	fn rejects_anything_else() {
		for raw in [
			"",
			"not json",
			"null",
			"[]",
			r#"{"type":"join"}"#,
			r#"{"type":"join","conversationId":5}"#,
			r#"{"type":"send","conversationId":"scv_1"}"#,
			r#"{"type":"ping"}"#,
			r#"{"conversationId":"scv_1"}"#,
		] {
			assert_eq!(parse_client_message(raw), None, "{raw}");
		}
	}

	#[test]
	fn repeated_limited_sends_close_the_socket() {
		let mut strikes = Strikes::default();
		for _ in 1..MAX_LIMITED_SENDS {
			assert!(!strikes.limited());
		}
		assert!(strikes.limited());
	}

	#[test]
	fn frames_fit_a_full_length_message() {
		let config = ws_config();
		assert_eq!(config.max_message_bytes, 24 * 1024);
		assert_eq!(config.reauth_interval, REAUTH_INTERVAL);
		// 4000 three-byte characters plus the envelope.
		let body = "€".repeat(4000);
		let frame = json!({ "type": "send", "conversationId": "scv_x", "body": body }).to_string();
		assert!(frame.len() < MAX_PAYLOAD_BYTES);
	}
}
