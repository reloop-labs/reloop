//! `GET /v1/ws` over a real socket: authenticated upgrade, the message
//! protocol, organization-scoped updates and the NATS fan-out.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reloop_service::bus::events;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_tungstenite::{
	MaybeTlsStream, WebSocketStream, connect_async,
	tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

use super::support::{Fixture, NewEmail, with_fixture};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
type WsError = tokio_tungstenite::tungstenite::Error;

async fn serve(fx: &Fixture) -> String {
	serve_app(fx.app()).await
}

async fn serve_app(app: axum::Router) -> String {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let address = listener.local_addr().unwrap();
	tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
	format!("ws://{address}/api/logs/v1/ws")
}

async fn connect(url: &str, key: Option<&str>) -> Result<Socket, WsError> {
	match key {
		Some(key) => connect_with(url, &[("x-api-key", key)]).await,
		None => connect_with(url, &[]).await,
	}
}

async fn connect_with(url: &str, extra: &[(&'static str, &str)]) -> Result<Socket, WsError> {
	let mut request = url.into_client_request().unwrap();
	let headers = request.headers_mut();
	headers.insert("user-agent", HeaderValue::from_static("be-logs-tests"));
	headers.insert(
		"x-forwarded-for",
		HeaderValue::from_str(&super::support::test_ip()).unwrap(),
	);
	for (name, value) in extra {
		headers.insert(*name, HeaderValue::from_str(value).unwrap());
	}
	connect_async(request).await.map(|(socket, _)| socket)
}

/// The handshake's HTTP status when the upgrade was refused.
fn refused_with(result: Result<Socket, WsError>) -> u16 {
	match result {
		Err(WsError::Http(response)) => response.status().as_u16(),
		other => panic!("expected a refused handshake, got {:?}", other.map(|_| ())),
	}
}

/// Waits until the server ends the socket; returns its close code, if any.
async fn closed(socket: &mut Socket) -> Option<u16> {
	loop {
		let next = tokio::time::timeout(Duration::from_secs(5), socket.next())
			.await
			.expect("socket still open after 5 s");
		match next {
			Some(Ok(Message::Close(frame))) => return frame.map(|f| u16::from(f.code)),
			Some(Ok(_)) => continue,
			None | Some(Err(_)) => return None,
		}
	}
}

async fn wait_for_clients(fx: &Fixture, expected: usize) {
	for _ in 0..100 {
		if fx.state.live.connected_clients(Some(&fx.org)) == expected {
			return;
		}
		tokio::time::sleep(Duration::from_millis(20)).await;
	}
	assert_eq!(fx.state.live.connected_clients(Some(&fx.org)), expected);
}

async fn next_json(socket: &mut Socket) -> Value {
	loop {
		let message = tokio::time::timeout(Duration::from_secs(5), socket.next())
			.await
			.expect("no message within 5 s")
			.expect("socket closed")
			.expect("socket error");
		if let Message::Text(text) = message {
			return serde_json::from_str(text.as_str()).unwrap();
		}
	}
}

async fn send(socket: &mut Socket, text: &str) {
	socket.send(Message::Text(text.into())).await.unwrap();
}

#[tokio::test]
async fn unauthenticated_upgrades_are_refused_with_401() {
	with_fixture(|fx| async move {
		let url = serve(&fx).await;
		for key in [None, Some("rl_not_a_real_key_123456789")] {
			assert_eq!(refused_with(connect(&url, key).await), 401);
		}
		assert_eq!(fx.state.live.connected_clients(None), 0);
	})
	.await;
}

#[tokio::test]
async fn protocol_and_organization_scoped_updates() {
	with_fixture(|fx| async move {
		let url = serve(&fx).await;
		let mut socket = connect(&url, Some(&fx.key)).await.unwrap();
		assert_eq!(
			next_json(&mut socket).await,
			json!({"type": "ready", "userId": fx.user, "organizationId": fx.org})
		);
		assert_eq!(fx.state.live.connected_clients(Some(&fx.org)), 1);

		send(&mut socket, r#"{"type":"ping"}"#).await;
		assert_eq!(next_json(&mut socket).await, json!({"type": "pong"}));
		send(&mut socket, "not json").await;
		assert_eq!(
			next_json(&mut socket).await,
			json!({"type": "error", "message": "Invalid message"})
		);

		// Another organization's update never arrives: the pong comes first.
		fx.state.live.broadcast_to_org(
			&fx.other_org,
			&json!({"type": "email_log_updated", "data": {}}),
		);
		send(&mut socket, r#"{"type":"ping"}"#).await;
		assert_eq!(next_json(&mut socket).await, json!({"type": "pong"}));

		// A live update loads the email and derives its display status.
		let email = fx
			.email(NewEmail {
				subject: "Live one",
				attachments: json!([{"id": "a"}]),
				..Default::default()
			})
			.await;
		fx.event(&email, "opened", json!({}), chrono::Utc::now().naive_utc())
			.await;
		crate::live::broadcast_email_log_live(&fx.state.live, &fx.state.db, &email).await;
		let update = next_json(&mut socket).await;
		assert_eq!(update["type"], "email_log_updated");
		assert_eq!(update["data"]["id"], email.as_str());
		assert_eq!(update["data"]["status"], "opened");
		assert_eq!(update["data"]["hasAttachments"], true);
		assert_eq!(update["data"]["source"], "transactional");

		// Through NATS, as the email services publish it.
		if fx.state.bus.ping().await.is_ok() {
			crate::ingest::email_live::subscribe(&fx.state.bus, &fx.state.db, &fx.state.live);
			let mut received = None;
			for _ in 0..20 {
				fx.state
					.bus
					.publish(events::EMAIL_OPENED, &json!({"emailLogId": email}))
					.await
					.unwrap();
				if let Ok(message) =
					tokio::time::timeout(Duration::from_millis(500), next_json(&mut socket)).await
				{
					received = Some(message);
					break;
				}
			}
			let received = received.expect("no update from NATS");
			assert_eq!(received["data"]["id"], email.as_str());
		} else {
			eprintln!("skipping NATS fan-out: NATS not reachable");
		}

		socket.close(None).await.unwrap();
		for _ in 0..50 {
			if fx.state.live.connected_clients(Some(&fx.org)) == 0 {
				break;
			}
			tokio::time::sleep(Duration::from_millis(20)).await;
		}
		assert_eq!(fx.state.live.connected_clients(Some(&fx.org)), 0);
	})
	.await;
}

#[tokio::test]
async fn restricted_keys_cannot_open_the_live_feed() {
	with_fixture(|fx| async move {
		fx.restrict_key(None).await;
		let url = serve(&fx).await;
		assert_eq!(refused_with(connect(&url, Some(&fx.key)).await), 403);
		assert_eq!(fx.state.live.connected_clients(None), 0);
	})
	.await;
}

#[tokio::test]
async fn oversized_frames_close_the_socket_before_being_buffered() {
	with_fixture(|fx| async move {
		let url = serve(&fx).await;
		let mut socket = connect(&url, Some(&fx.key)).await.unwrap();
		assert_eq!(next_json(&mut socket).await["type"], "ready");
		// One byte over 64 KiB, in a single frame.
		let big = "x".repeat(64 * 1024 + 1);
		let _ = socket.send(Message::Text(big.into())).await;
		closed(&mut socket).await;
		wait_for_clients(&fx, 0).await;
	})
	.await;
}

#[tokio::test]
async fn sockets_per_client_are_capped() {
	with_fixture(|fx| async move {
		let url = serve(&fx).await;
		let mut open = Vec::new();
		for _ in 0..crate::config::WS_MAX_PER_CLIENT {
			let mut socket = connect(&url, Some(&fx.key)).await.unwrap();
			assert_eq!(next_json(&mut socket).await["type"], "ready");
			open.push(socket);
		}
		assert_eq!(refused_with(connect(&url, Some(&fx.key)).await), 429);
		// Closing one frees its slot.
		open.pop().unwrap().close(None).await.unwrap();
		wait_for_clients(&fx, crate::config::WS_MAX_PER_CLIENT - 1).await;
		assert!(connect(&url, Some(&fx.key)).await.is_ok());
	})
	.await;
}

#[tokio::test]
async fn sockets_per_organization_are_capped() {
	with_fixture(|fx| async move {
		let app = fx.app_with(|config| {
			config.ws.max_per_organization = 2;
			config.ws.max_per_client = 100;
		});
		let url = serve_app(app).await;
		let cookie = fx.session_cookie().await;
		let first = connect(&url, Some(&fx.key)).await.unwrap();
		let origin = fx.state.config.base_url.clone();
		let second = connect_with(&url, &[("cookie", &cookie), ("origin", &origin)])
			.await
			.unwrap();
		// A third client of the organization, whoever it is.
		assert_eq!(refused_with(connect(&url, Some(&fx.key)).await), 429);
		drop((first, second));
	})
	.await;
}

#[tokio::test]
async fn cookie_upgrades_need_an_allowed_origin() {
	with_fixture(|fx| async move {
		let url = serve(&fx).await;
		let cookie = fx.session_cookie().await;
		let base_origin = crate::config::origin_of(&fx.state.config.base_url).unwrap();
		assert_eq!(
			refused_with(connect_with(&url, &[("cookie", &cookie)]).await),
			403
		);
		assert_eq!(
			refused_with(
				connect_with(
					&url,
					&[("cookie", &cookie), ("origin", "https://evil.test")]
				)
				.await
			),
			403
		);
		let mut socket = connect_with(&url, &[("cookie", &cookie), ("origin", &base_origin)])
			.await
			.unwrap();
		assert_eq!(
			next_json(&mut socket).await,
			json!({"type": "ready", "userId": fx.user, "organizationId": fx.org})
		);
		// An API key needs no Origin, even from another site.
		let mut keyed = connect_with(
			&url,
			&[("x-api-key", &fx.key), ("origin", "https://evil.test")],
		)
		.await
		.unwrap();
		assert_eq!(next_json(&mut keyed).await["type"], "ready");
	})
	.await;
}

#[tokio::test]
async fn sockets_close_with_1008_once_their_credentials_stop_working() {
	with_fixture(|fx| async move {
		let app = fx.app_with(|config| config.ws.reauth_interval = Duration::from_millis(200));
		let url = serve_app(app).await;
		let mut socket = connect(&url, Some(&fx.key)).await.unwrap();
		assert_eq!(next_json(&mut socket).await["type"], "ready");

		// Still valid: several re-checks pass and the socket stays usable.
		tokio::time::sleep(Duration::from_millis(500)).await;
		send(&mut socket, r#"{"type":"ping"}"#).await;
		assert_eq!(next_json(&mut socket).await, json!({"type": "pong"}));

		// Disabled (and evicted from the credential cache, as the api-key
		// service does): the next re-check closes the socket.
		sqlx::query("UPDATE apikey SET enabled = false WHERE id = $1")
			.bind(&fx.key_id)
			.execute(&fx.state.db)
			.await
			.unwrap();
		reloop_service::auth::apikey::invalidate(
			&fx.state.credential_cache,
			&reloop_service::auth::apikey::hash_api_key(&fx.key),
		)
		.await
		.unwrap();
		assert_eq!(closed(&mut socket).await, Some(1008));
		wait_for_clients(&fx, 0).await;
	})
	.await;
}
