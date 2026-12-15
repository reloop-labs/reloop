//! `GET /v1/ws` (`routes/ws/inbox.ws.ts`): the live inbox WebSocket. `auth`
//! (API key, session or OAuth, with an organization); restricted API keys
//! only hear about the mailboxes their scope allows, fixed at connect time.
//! Frames: `ready`, `pong`, `mailbox_subscribed`, `mailbox_unsubscribed`,
//! `error`, plus whatever `Rooms::broadcast_to_org` sends.
//!
//! Client messages (`parseClientMessage`): `subscribe_mailbox` /
//! `join_mailbox` and `unsubscribe_mailbox` / `leave_mailbox` with a string
//! `mailboxId`, and `ping`. Anything else gets `{type:"error", message:
//! "Invalid message"}`.
//!
//! Not in the OpenAPI document (the TS spec listed it under the invalid
//! method `ws`).
//!
//! RUST.md's WebSocket checklist, which the TS route lacked (Bun's 16 MB
//! payloads, no caps, no `Origin` check, no re-auth): before the upgrade a
//! cookie (session) upgrade needs an allowed `Origin` (403) and the socket
//! must fit the per-organization / per-client caps (429); once open, frames
//! and messages are capped at 64 KiB, the server pings every 30 s, a silent
//! socket closes after 120 s, and the credentials are checked again every
//! 60 s (close 1008 `Unauthorized` when they fail or the organization
//! changed).

use std::{collections::HashSet, sync::Arc};

use axum::{
	Router,
	extract::{
		State,
		ws::{
			Message, Utf8Bytes, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
		},
	},
	http::HeaderMap,
	response::{IntoResponse, Response},
	routing::get,
};
use futures_util::{SinkExt, StreamExt};
use reloop_service::{
	auth::{Auth, AuthContext},
	ws::{
		GOING_AWAY_CLOSE, Liveness, Tick, WsConfig, WsSockets, client_identity, close_message,
		send_within, still_authorized, unauthorized_close, upgrade_required,
	},
};
use serde_json::{Value, json};

use crate::{
	config::Config,
	rooms::{InboxWsClient, send_to_client},
	scope::{self, MailboxScope},
	state::AppState,
};

/// Socket limits and caps (`reloop_service::ws`); `AppState::ws` holds it.
pub struct WsState {
	pub config: WsConfig,
	pub sockets: Arc<WsSockets>,
}

impl std::fmt::Debug for WsState {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("WsState")
			.field("config", &self.config)
			.finish_non_exhaustive()
	}
}

impl WsState {
	/// The `reloop_service::ws` defaults; allowed origins are `BASE_URL`'s
	/// plus `WS_ALLOWED_ORIGINS`.
	pub fn new(config: &Config) -> Arc<Self> {
		let config = WsConfig::from_env(&config.base_url);
		Arc::new(Self {
			sockets: config.sockets(),
			config,
		})
	}
}

/// This group's routes, relative to `/api/inbox`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new().route("/v1/ws", get(inbox_ws))
}

/// `ClientMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMessage {
	SubscribeMailbox { mailbox_id: String },
	UnsubscribeMailbox { mailbox_id: String },
	Ping,
}

/// Elysia's parse of an incoming text frame (`body: t.Unknown()`): text
/// starting with `"`, `/`, `[` or `{` is tried as JSON; a numeric string
/// becomes a number; anything else stays a string.
fn elysia_parse(raw: &str) -> Value {
	if raw.starts_with(['"', '/', '[', '{'])
		&& let Ok(value) = serde_json::from_str::<Value>(raw)
	{
		return value;
	}
	if let Ok(n) = raw.trim().parse::<f64>()
		&& !raw.trim().is_empty()
		&& let Some(number) = serde_json::Number::from_f64(n)
	{
		return Value::Number(number);
	}
	Value::String(raw.to_string())
}

/// `parseClientMessage(message)`, after Elysia's own parse: a string is
/// parsed as JSON once more; `None` for anything that is not one of the
/// known shapes (extra fields are ignored).
pub fn parse_client_message(raw: &str) -> Option<ClientMessage> {
	let data = match elysia_parse(raw) {
		Value::String(text) => serde_json::from_str::<Value>(&text).ok()?,
		other => other,
	};
	let msg = data.as_object()?;
	let kind = msg.get("type").and_then(Value::as_str);
	let mailbox_id = msg.get("mailboxId").and_then(Value::as_str);
	match (kind, mailbox_id) {
		(Some("subscribe_mailbox" | "join_mailbox"), Some(mailbox_id)) => {
			Some(ClientMessage::SubscribeMailbox {
				mailbox_id: mailbox_id.to_string(),
			})
		}
		(Some("unsubscribe_mailbox" | "leave_mailbox"), Some(mailbox_id)) => {
			Some(ClientMessage::UnsubscribeMailbox {
				mailbox_id: mailbox_id.to_string(),
			})
		}
		(Some("ping"), _) => Some(ClientMessage::Ping),
		_ => None,
	}
}

/// `{ type: "error", message }`.
fn error_frame(message: &str) -> Value {
	json!({ "type": "error", "message": message })
}

/// The upgrade. `Auth` refuses (401) before anything else, as the `auth`
/// macro did.
pub async fn inbox_ws(
	Auth(ctx): Auth,
	State(state): State<AppState>,
	headers: HeaderMap,
	upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
	let ws = state.ws.clone();
	if let Err(error) = ws.config.check_origin(&ctx, &headers) {
		return error.into_response();
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let upgrade = match upgrade {
		Ok(upgrade) => upgrade,
		Err(_) => return upgrade_required().into_response(),
	};
	let slot = match ws.sockets.acquire(&organization_id, &client_identity(&ctx)) {
		Ok(slot) => slot,
		Err(error) => return error.into_response(),
	};
	ws.config
		.limit(upgrade)
		.on_upgrade(move |socket| async move {
			let _slot = slot;
			run(state, headers, ctx, socket).await;
		})
}

/// Sends one frame; `false` when the client is gone or not reading.
async fn send_text(
	sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
	config: &WsConfig,
	text: String,
) -> bool {
	send_within(
		sink,
		Message::Text(Utf8Bytes::from(text)),
		config.send_timeout,
	)
	.await
}

/// `open`, then `message` per frame, then `close`.
async fn run(state: AppState, headers: HeaderMap, ctx: AuthContext, socket: WebSocket) {
	let config = state.ws.config.clone();
	let (mut sink, mut stream) = socket.split();
	let user_id = ctx.user_id.clone();
	let organization_id = ctx.organization_id.clone().unwrap_or_default();

	// API keys can open this socket too. A restricted key only receives
	// events for the mailboxes its scope allows, fixed at connect time.
	let allowed_mailboxes =
		match scope::resolve_mailbox_scope(&state.db, &organization_id, ctx.api_key_id.as_deref())
			.await
		{
			Ok(MailboxScope::Unrestricted) => None,
			Ok(MailboxScope::Restricted { mailbox_ids, .. }) => {
				Some(mailbox_ids.into_iter().collect::<HashSet<_>>())
			}
			Err(error) => {
				// TS let the rejection escape `open` and left the socket idle.
				tracing::error!(
					status = error.status.as_u16(),
					"[inbox-ws] Could not load the API key scope"
				);
				let _ = sink.send(close_message(1011, "Internal error")).await;
				return;
			}
		};

	let (client, mut outbox) =
		InboxWsClient::new(cuid2::create_id(), Some(user_id.clone()), allowed_mailboxes);
	state.rooms.join_org_room(&organization_id, &client);
	send_to_client(
		&client,
		&json!({
			"type": "ready",
			"userId": user_id,
			"organizationId": organization_id,
		}),
	);
	tracing::info!("[inbox-ws] Client connected for org: {organization_id} (user: {user_id})");

	let mut live = Liveness::new(&config);
	let mut close: Option<Message> = None;
	let mut open = true;
	while open {
		tokio::select! {
			incoming = stream.next() => {
				// Closed, broken, or a frame over the size limit.
				let Some(Ok(message)) = incoming else { break };
				live.touch();
				match message {
					Message::Close(_) => break,
					Message::Ping(_) | Message::Pong(_) => {}
					// A Buffer was not a string or an object with `type`.
					Message::Binary(_) => send_to_client(&client, &error_frame("Invalid message")),
					Message::Text(text) => handle(&client, text.as_str()),
				}
			}
			Some(frame) = outbox.recv() => {
				open = send_text(&mut sink, &config, frame).await;
			}
			tick = live.tick() => match tick {
				Tick::Ping => {
					open = send_within(&mut sink, Message::Ping(Default::default()), config.send_timeout).await;
				}
				Tick::Reauth => {
					let recheck = state.auth.auth(&headers).await;
					if !still_authorized(&organization_id, recheck.as_ref()) {
						close = Some(unauthorized_close());
						break;
					}
				}
				Tick::Idle => break,
				Tick::Shutdown => {
					close = Some(close_message(GOING_AWAY_CLOSE, "Server shutting down"));
					break;
				}
			},
		}
	}

	state.rooms.remove_client(&client);
	drop(outbox);
	if let Some(close) = close {
		send_within(&mut sink, close, config.send_timeout).await;
	}
	tracing::info!("[inbox-ws] Client disconnected (user: {user_id})");
}

/// `message`: one client frame. Replies go through the client's queue, so
/// they keep their order with broadcasts.
///
/// Subscriptions are acknowledged and nothing else, as the TS route behaved:
/// Elysia wraps the socket in a new `ElysiaWS` for every handler call, so the
/// `message` handler's `getOrCreateClient(ws)` missed its `WeakMap` and made a
/// fresh client each time, outside every room and without the API key's
/// scope. Its `clientMayReceive` check therefore passed for any mailbox and
/// `subscribeMailbox` filled a set no broadcast ever read: every socket keeps
/// hearing about all the mailboxes it may see (the room client's scope,
/// fixed at connect, still filters delivery).
fn handle(client: &Arc<InboxWsClient>, text: &str) {
	let Some(parsed) = parse_client_message(text) else {
		send_to_client(client, &error_frame("Invalid message"));
		return;
	};
	match parsed {
		ClientMessage::Ping => send_to_client(client, &json!({ "type": "pong" })),
		ClientMessage::SubscribeMailbox { mailbox_id } => send_to_client(
			client,
			&json!({ "type": "mailbox_subscribed", "mailboxId": mailbox_id }),
		),
		ClientMessage::UnsubscribeMailbox { mailbox_id } => send_to_client(
			client,
			&json!({ "type": "mailbox_unsubscribed", "mailboxId": mailbox_id }),
		),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_the_known_client_messages() {
		assert_eq!(
			parse_client_message(r#"{"type":"subscribe_mailbox","mailboxId":"mbx_1"}"#),
			Some(ClientMessage::SubscribeMailbox {
				mailbox_id: "mbx_1".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"join_mailbox","mailboxId":"mbx_1","x":1}"#),
			Some(ClientMessage::SubscribeMailbox {
				mailbox_id: "mbx_1".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"leave_mailbox","mailboxId":"mbx_1"}"#),
			Some(ClientMessage::UnsubscribeMailbox {
				mailbox_id: "mbx_1".into()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"unsubscribe_mailbox","mailboxId":""}"#),
			Some(ClientMessage::UnsubscribeMailbox {
				mailbox_id: String::new()
			})
		);
		assert_eq!(
			parse_client_message(r#"{"type":"ping"}"#),
			Some(ClientMessage::Ping)
		);
		// A JSON string holding JSON is parsed twice, as Elysia then TS did.
		assert_eq!(
			parse_client_message(r#""{\"type\":\"ping\"}""#),
			Some(ClientMessage::Ping)
		);
	}

	#[test]
	fn rejects_anything_else() {
		for raw in [
			"",
			"ping",
			"null",
			"42",
			"[]",
			r#"{"type":"subscribe_mailbox"}"#,
			r#"{"type":"subscribe_mailbox","mailboxId":5}"#,
			r#"{"type":"join"}"#,
			r#"{"mailboxId":"mbx_1"}"#,
		] {
			assert_eq!(parse_client_message(raw), None, "{raw}");
		}
	}

	#[tokio::test]
	async fn frames_answer_through_the_client_queue() {
		let allowed = Some(HashSet::from(["mbx_ok".to_string()]));
		let (client, mut outbox) = InboxWsClient::new("c1".into(), Some("u1".into()), allowed);
		handle(&client, r#"{"type":"ping"}"#);
		handle(&client, "nope");
		// As the live TS route: acknowledged even outside the key's scope.
		handle(
			&client,
			r#"{"type":"subscribe_mailbox","mailboxId":"mbx_other"}"#,
		);
		handle(&client, r#"{"type":"join_mailbox","mailboxId":"mbx_ok"}"#);
		handle(&client, r#"{"type":"leave_mailbox","mailboxId":"mbx_ok"}"#);
		let mut frames = Vec::new();
		while let Ok(frame) = outbox.try_recv() {
			frames.push(serde_json::from_str::<Value>(&frame).unwrap());
		}
		assert_eq!(
			frames,
			[
				json!({"type": "pong"}),
				json!({"type": "error", "message": "Invalid message"}),
				json!({"type": "mailbox_subscribed", "mailboxId": "mbx_other"}),
				json!({"type": "mailbox_subscribed", "mailboxId": "mbx_ok"}),
				json!({"type": "mailbox_unsubscribed", "mailboxId": "mbx_ok"}),
			]
		);
		assert!(client.subscribed_mailboxes().is_empty());
	}

	#[tokio::test]
	async fn subscriptions_do_not_filter_broadcasts() {
		let rooms = crate::rooms::Rooms::default();
		let (open, mut open_out) = InboxWsClient::new("open".into(), Some("u1".into()), None);
		let (scoped, mut scoped_out) = InboxWsClient::new(
			"scoped".into(),
			Some("u1".into()),
			Some(HashSet::from(["mbx_a".to_string()])),
		);
		rooms.join_org_room("org", &open);
		rooms.join_org_room("org", &scoped);
		handle(&open, r#"{"type":"subscribe_mailbox","mailboxId":"mbx_a"}"#);
		handle(
			&scoped,
			r#"{"type":"subscribe_mailbox","mailboxId":"mbx_b"}"#,
		);
		rooms.broadcast_to_org("org", &json!({"type": "event"}), Some("mbx_b"));
		let frames = |out: &mut tokio::sync::mpsc::Receiver<String>| {
			let mut types = Vec::new();
			while let Ok(frame) = out.try_recv() {
				let frame: Value = serde_json::from_str(&frame).unwrap();
				types.push(frame["type"].as_str().unwrap().to_string());
			}
			types
		};
		// Subscribed to mbx_a only, the open socket still hears about mbx_b;
		// the scoped one never does.
		assert_eq!(frames(&mut open_out), ["mailbox_subscribed", "event"]);
		assert_eq!(frames(&mut scoped_out), ["mailbox_subscribed"]);
	}
}
