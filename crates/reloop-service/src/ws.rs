//! WebSocket building blocks: the checks a long-lived socket needs, lifted
//! from `logs`' live feed (`logs/src/routes/ws.rs`) so every service applies
//! them the same way (RUST.md security checklist, "WebSockets").
//!
//! - **Origin.** A cookie (session) upgrade must come from an allowed
//!   `Origin` ([`WsConfig::check_origin`]), so another site cannot open a
//!   socket with the user's cookies (cross-site WebSocket hijacking). API
//!   keys and Bearer tokens are never sent by a browser on its own.
//! - **Caps.** [`WsSockets::acquire`] refuses (429) a socket past the
//!   per-organization or per-client limit, before upgrading. The returned
//!   [`WsSlot`] frees its place on drop. Limits are per process.
//! - **Sizes.** [`WsConfig::limit`] sets `max_frame_size` as well as
//!   `max_message_size`: a frame is buffered whole before the message limit
//!   applies.
//! - **Liveness.** [`Liveness`] drives one socket's timers: a protocol ping
//!   every [`WsConfig::ping_interval`] (browsers answer on their own), an
//!   idle timeout reset by any incoming frame, a periodic re-authentication
//!   (close with [`UNAUTHORIZED_CLOSE`] when it fails, see
//!   [`still_authorized`]) and the process shutdown signal.
//!
//! ```ignore
//! let slot = state.ws.sockets.acquire(&org_id, &client_identity(&ctx))?;
//! state.ws.config.check_origin(&ctx, &headers)?;
//! state.ws.config.limit(upgrade).on_upgrade(move |socket| async move {
//!     let _slot = slot;
//!     let mut live = Liveness::new(&config);
//!     loop {
//!         tokio::select! {
//!             frame = stream.next() => { live.touch(); /* ... */ }
//!             tick = live.tick() => match tick {
//!                 Tick::Ping => { /* send Message::Ping */ }
//!                 Tick::Reauth => { /* re-run auth; close 1008 when it fails */ }
//!                 Tick::Idle | Tick::Shutdown => break,
//!             },
//!         }
//!     }
//! })
//! ```

use std::{
	collections::HashMap,
	sync::{Arc, Mutex},
	time::Duration,
};

use axum::{
	extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocketUpgrade},
	http::{HeaderMap, header},
};
use futures_util::{Sink, SinkExt};
use tokio::time::{Instant, Interval, MissedTickBehavior};

use crate::{
	auth::{AuthContext, AuthType},
	config::env_opt,
	error::ApiError,
};

/// Close code for a connection whose credentials no longer hold (policy
/// violation).
pub const UNAUTHORIZED_CLOSE: u16 = 1008;
/// Close code when the server goes away (shutdown).
pub const GOING_AWAY_CLOSE: u16 = 1001;

/// Limits and timers for one kind of socket.
#[derive(Debug, Clone)]
pub struct WsConfig {
	/// Origins a cookie-authenticated upgrade may come from: `BASE_URL`'s
	/// plus `WS_ALLOWED_ORIGINS` (comma-separated). Lowercase, no trailing
	/// slash (see [`origin_of`]).
	pub allowed_origins: Vec<String>,
	pub max_per_organization: usize,
	pub max_per_client: usize,
	/// Largest frame and message accepted from the client.
	pub max_message_bytes: usize,
	/// How often the credentials of an open socket are checked again.
	pub reauth_interval: Duration,
	/// A socket that sends nothing (not even a pong) for this long is closed.
	pub idle_timeout: Duration,
	/// How often the server sends a protocol ping. Must be well below
	/// `idle_timeout`, so a live but quiet client stays open.
	pub ping_interval: Duration,
	/// A client that does not read for this long is dropped.
	pub send_timeout: Duration,
}

impl WsConfig {
	/// Defaults from `logs`: 100 sockets per organization, 10 per client,
	/// 64 KiB messages, re-auth every 60 s, 120 s idle timeout (Bun's
	/// default), ping every 30 s, 10 s send timeout. Origins from
	/// `base_url` and `WS_ALLOWED_ORIGINS`.
	pub fn from_env(base_url: &str) -> Self {
		let extra = env_opt("WS_ALLOWED_ORIGINS").unwrap_or_default();
		Self::with_origins(std::iter::once(base_url).chain(extra.split(',')))
	}

	/// The defaults with these allowed origins (any URL; reduced with
	/// [`origin_of`], unusable ones dropped).
	pub fn with_origins<'a>(origins: impl IntoIterator<Item = &'a str>) -> Self {
		Self {
			allowed_origins: origins.into_iter().filter_map(origin_of).collect(),
			max_per_organization: 100,
			max_per_client: 10,
			max_message_bytes: 64 * 1024,
			reauth_interval: Duration::from_secs(60),
			idle_timeout: Duration::from_secs(120),
			ping_interval: Duration::from_secs(30),
			send_timeout: Duration::from_secs(10),
		}
	}

	/// Whether a browser `Origin` header value is one of ours.
	pub fn allows_origin(&self, origin: &str) -> bool {
		origin_of(origin).is_some_and(|origin| self.allowed_origins.contains(&origin))
	}

	/// A session upgrade needs one of our origins (403 otherwise); other
	/// credentials need none.
	pub fn check_origin(&self, ctx: &AuthContext, headers: &HeaderMap) -> Result<(), ApiError> {
		if ctx.auth_type != AuthType::Session {
			return Ok(());
		}
		let origin = headers
			.get(header::ORIGIN)
			.and_then(|value| value.to_str().ok());
		match origin {
			Some(origin) if self.allows_origin(origin) => Ok(()),
			_ => Err(origin_not_allowed()),
		}
	}

	/// Applies the frame and message caps to an upgrade.
	pub fn limit(&self, upgrade: WebSocketUpgrade) -> WebSocketUpgrade {
		upgrade
			.max_frame_size(self.max_message_bytes)
			.max_message_size(self.max_message_bytes)
	}

	pub fn sockets(&self) -> Arc<WsSockets> {
		WsSockets::new(self.max_per_organization, self.max_per_client)
	}
}

/// `scheme://host[:port]` of a URL or origin, lowercase; `None` for anything
/// else (including the literal `null` origin).
pub fn origin_of(url: &str) -> Option<String> {
	let url = url.trim().to_ascii_lowercase();
	let (scheme, rest) = url.split_once("://")?;
	let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
	if !matches!(scheme, "http" | "https") || host.is_empty() {
		return None;
	}
	Some(format!("{scheme}://{host}"))
}

/// Whether the request asks for a WebSocket (`Upgrade: websocket`).
pub fn wants_websocket(headers: &HeaderMap) -> bool {
	headers
		.get(header::UPGRADE)
		.and_then(|value| value.to_str().ok())
		.is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
}

/// Who a socket counts against: the API key, else the user.
pub fn client_identity(ctx: &AuthContext) -> String {
	match &ctx.api_key_id {
		Some(api_key_id) => format!("key:{api_key_id}"),
		None => format!("user:{}", ctx.user_id),
	}
}

/// Whether a re-check lets the socket stay open: the same credentials still
/// authenticate, for the same organization (switching the active
/// organization in another tab closes it).
pub fn still_authorized(organization_id: &str, recheck: Option<&AuthContext>) -> bool {
	recheck.is_some_and(|ctx| ctx.organization_id.as_deref() == Some(organization_id))
}

pub fn origin_not_allowed() -> ApiError {
	ApiError::new(403, "WebSocket origin not allowed")
		.why("A cookie-authenticated WebSocket must be opened from a Reloop page.")
		.fix(
			"Open the connection from the dashboard, or authenticate with an API key instead of a cookie.",
		)
}

pub fn upgrade_required() -> ApiError {
	ApiError::new(426, "Upgrade required")
		.why("This endpoint only accepts WebSocket connections.")
		.fix("Connect with a WebSocket client (Upgrade: websocket).")
}

#[derive(Default)]
struct Counts {
	organizations: HashMap<Arc<str>, usize>,
	clients: HashMap<Arc<str>, usize>,
}

/// The open sockets of one kind, shared in the service state.
pub struct WsSockets {
	per_organization: usize,
	per_client: usize,
	counts: Mutex<Counts>,
}

impl WsSockets {
	pub fn new(per_organization: usize, per_client: usize) -> Arc<Self> {
		Arc::new(Self {
			per_organization,
			per_client,
			counts: Mutex::default(),
		})
	}

	/// Takes a place for a new socket, or 429 when the organization or the
	/// client ([`client_identity`]) already holds as many as allowed. Checked
	/// and counted under one lock, so a burst of upgrades cannot pass the caps.
	pub fn acquire(
		self: &Arc<Self>,
		organization_id: &str,
		client: &str,
	) -> Result<WsSlot, ApiError> {
		let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		let in_organization = counts
			.organizations
			.get(organization_id)
			.copied()
			.unwrap_or(0);
		let of_client = counts.clients.get(client).copied().unwrap_or(0);
		let over = if in_organization >= self.per_organization {
			Some(("organization", self.per_organization))
		} else if of_client >= self.per_client {
			Some(("API key or user", self.per_client))
		} else {
			None
		};
		if let Some((who, max)) = over {
			return Err(ApiError::new(429, "Too many open connections")
				.why(format!(
					"This {who} already has {max} open WebSocket connections."
				))
				.fix("Close an existing connection before opening another."));
		}
		let organization: Arc<str> = Arc::from(organization_id);
		let client: Arc<str> = Arc::from(client);
		*counts
			.organizations
			.entry(organization.clone())
			.or_default() += 1;
		*counts.clients.entry(client.clone()).or_default() += 1;
		Ok(WsSlot {
			sockets: self.clone(),
			organization,
			client,
		})
	}

	/// Open sockets of an organization.
	pub fn open_for_organization(&self, organization_id: &str) -> usize {
		let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		counts
			.organizations
			.get(organization_id)
			.copied()
			.unwrap_or(0)
	}

	fn release(&self, organization: &str, client: &str) {
		let mut counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
		let Counts {
			organizations,
			clients,
		} = &mut *counts;
		decrement(organizations, organization);
		decrement(clients, client);
	}
}

fn decrement(map: &mut HashMap<Arc<str>, usize>, key: &str) {
	if let Some(n) = map.get_mut(key) {
		*n -= 1;
		if *n == 0 {
			map.remove(key);
		}
	}
}

/// A place taken by [`WsSockets::acquire`]; freed on drop. Move it into the
/// socket task so it lives exactly as long as the socket.
pub struct WsSlot {
	sockets: Arc<WsSockets>,
	organization: Arc<str>,
	client: Arc<str>,
}

impl Drop for WsSlot {
	fn drop(&mut self) {
		self.sockets.release(&self.organization, &self.client);
	}
}

/// What [`Liveness::tick`] woke up for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
	/// Send a protocol ping.
	Ping,
	/// Check the credentials again.
	Reauth,
	/// Nothing arrived for `idle_timeout`: close.
	Idle,
	/// The process is shutting down: close.
	Shutdown,
}

/// The timers of one open socket.
pub struct Liveness {
	ping: Interval,
	reauth: Interval,
	idle_timeout: Duration,
	idle_deadline: Instant,
}

impl Liveness {
	pub fn new(config: &WsConfig) -> Self {
		let now = Instant::now();
		let interval = |every: Duration| {
			let mut interval = tokio::time::interval_at(now + every, every);
			interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
			interval
		};
		Self {
			ping: interval(config.ping_interval),
			reauth: interval(config.reauth_interval),
			idle_timeout: config.idle_timeout,
			idle_deadline: now + config.idle_timeout,
		}
	}

	/// Call for every frame received (pongs included).
	pub fn touch(&mut self) {
		self.idle_deadline = Instant::now() + self.idle_timeout;
	}

	/// Waits for the next timer. Cancel-safe, for use in `tokio::select!`.
	/// When several are due at once: shutdown, idle, re-auth, then ping.
	pub async fn tick(&mut self) -> Tick {
		tokio::select! {
			biased;
			() = crate::shutdown::wait() => Tick::Shutdown,
			() = tokio::time::sleep_until(self.idle_deadline) => Tick::Idle,
			_ = self.reauth.tick() => Tick::Reauth,
			_ = self.ping.tick() => Tick::Ping,
		}
	}
}

/// Sends one message within `timeout`; `false` when the client is gone or
/// not reading.
pub async fn send_within<S>(sink: &mut S, message: Message, timeout: Duration) -> bool
where
	S: Sink<Message> + Unpin,
{
	matches!(
		tokio::time::timeout(timeout, sink.send(message)).await,
		Ok(Ok(()))
	)
}

/// A close frame with `code` and a short reason.
pub fn close_message(code: u16, reason: &'static str) -> Message {
	Message::Close(Some(CloseFrame {
		code,
		reason: Utf8Bytes::from_static(reason),
	}))
}

/// The close frame for failed re-authentication (1008 `Unauthorized`).
pub fn unauthorized_close() -> Message {
	close_message(UNAUTHORIZED_CLOSE, "Unauthorized")
}

#[cfg(test)]
mod tests {
	use super::*;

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
	fn origins_come_from_base_url_and_the_allow_list() {
		assert_eq!(
			origin_of("https://Reloop.sh/dashboard/x").as_deref(),
			Some("https://reloop.sh")
		);
		for not_an_origin in ["null", "", "reloop.sh", "ftp://reloop.sh", "https://"] {
			assert_eq!(origin_of(not_an_origin), None, "{not_an_origin}");
		}
		let ws = WsConfig::with_origins(["https://reloop.sh/x", "", "http://localhost:3000"]);
		assert_eq!(
			ws.allowed_origins,
			["https://reloop.sh", "http://localhost:3000"]
		);
		assert!(ws.allows_origin("HTTPS://RELOOP.SH/"));
		assert!(!ws.allows_origin("https://reloop.sh.evil.test"));
		assert!(!ws.allows_origin("http://reloop.sh"));
		assert!(!ws.allows_origin("null"));
	}

	#[test]
	fn cookie_upgrades_need_one_of_our_origins() {
		let ws = WsConfig::with_origins(["https://reloop.sh"]);
		let with_origin = |origin: Option<&str>| {
			let mut headers = HeaderMap::new();
			if let Some(origin) = origin {
				headers.insert(header::ORIGIN, origin.parse().unwrap());
			}
			headers
		};
		let session = ctx(AuthType::Session, "org_1");
		assert!(
			ws.check_origin(&session, &with_origin(Some("https://reloop.sh")))
				.is_ok()
		);
		for refused in [None, Some("https://evil.test"), Some("null")] {
			let error = ws
				.check_origin(&session, &with_origin(refused))
				.unwrap_err();
			assert_eq!(error.status, 403, "{refused:?}");
		}
		for auth_type in [AuthType::Apikey, AuthType::Oauth] {
			assert!(
				ws.check_origin(
					&ctx(auth_type, "o"),
					&with_origin(Some("https://evil.test"))
				)
				.is_ok()
			);
		}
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

	#[test]
	fn a_socket_stays_open_only_for_the_same_organization() {
		assert!(still_authorized(
			"org_1",
			Some(&ctx(AuthType::Session, "org_1"))
		));
		assert!(!still_authorized(
			"org_1",
			Some(&ctx(AuthType::Session, "org_2"))
		));
		assert!(!still_authorized("org_1", None));
	}

	#[test]
	fn sockets_count_against_the_key_or_the_user() {
		assert_eq!(client_identity(&ctx(AuthType::Apikey, "o")), "key:key_1");
		assert_eq!(client_identity(&ctx(AuthType::Session, "o")), "user:user_1");
	}

	#[test]
	fn caps_per_organization_and_client_free_on_drop() {
		let sockets = WsSockets::new(2, 1);
		let a = sockets.acquire("org", "user:a").unwrap();
		assert_eq!(sockets.acquire("org", "user:a").err().unwrap().status, 429);
		let b = sockets.acquire("org", "user:b").unwrap();
		let error = sockets.acquire("org", "user:c").err().unwrap();
		assert_eq!(error.status, 429);
		assert!(error.body.why.unwrap().contains("organization"));
		assert_eq!(sockets.open_for_organization("org"), 2);
		drop(a);
		assert!(sockets.acquire("org", "user:a").is_ok());
		drop(b);
		assert_eq!(sockets.open_for_organization("org"), 0);
	}

	#[tokio::test(start_paused = true)]
	async fn liveness_pings_reauths_and_times_out() {
		let config = WsConfig {
			ping_interval: Duration::from_secs(10),
			reauth_interval: Duration::from_secs(25),
			idle_timeout: Duration::from_secs(40),
			..WsConfig::with_origins([])
		};
		let mut live = Liveness::new(&config);
		assert_eq!(live.tick().await, Tick::Ping); // 10 s
		assert_eq!(live.tick().await, Tick::Ping); // 20 s
		live.touch(); // idle deadline now 60 s
		assert_eq!(live.tick().await, Tick::Reauth); // 25 s
		assert_eq!(live.tick().await, Tick::Ping); // 30 s
		assert_eq!(live.tick().await, Tick::Ping); // 40 s
		assert_eq!(live.tick().await, Tick::Reauth); // 50 s
		assert_eq!(live.tick().await, Tick::Ping); // 50 s
		assert_eq!(live.tick().await, Tick::Idle); // 60 s
	}
}
