//! Rooms: one live `Y.Doc` per template being edited, its awareness, its
//! sockets and the task that persists it.
//!
//! Lifecycle:
//! 1. The first socket for a template creates the room and loads the
//!    document from Redis, once (the TS server re-bound persistence on every
//!    join and stored each update once per client that had ever joined).
//!    A load that fails refuses the socket rather than starting from an
//!    empty document that would later be compacted over the stored one.
//! 2. Updates are applied under the room lock, relayed to the other
//!    sockets, and queued for the room's persister, which appends them
//!    (merged when several are waiting) and compacts every 100 entries.
//! 3. A room with no sockets for [`Limits::idle_room`] (30 s, as TS) is
//!    evicted: the persister flushes, compacts, and the room is dropped.
//!    A socket arriving meanwhile waits for that, then loads afresh.
//! 4. On shutdown every room is closed and flushed the same way.
//!
//! Rooms live in this process's memory, so one template must be served by
//! one process: the TS and Rust servers cannot share `/collab` traffic.

use std::{
	collections::HashMap,
	panic::{AssertUnwindSafe, catch_unwind},
	sync::{
		Arc, Mutex, MutexGuard,
		atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
	},
	time::Duration,
};

use bytes::Bytes;
use reloop_service::{
	cache::Redis,
	ws::{WsConfig, WsSockets},
};
use tokio::{
	sync::{Notify, OnceCell, mpsc, watch},
	task::JoinHandle,
	time::Instant,
};
use yrs::{Doc, ReadTxn, StateVector, Transact, updates::encoder::Encode};

use super::{
	persistence::{self, Compacted},
	presence::{ConnId, Presence, Sender},
	protocol::{self, Incoming},
};

/// Encoded `TransactionMut::encode_update_v1` of a transaction that changed
/// nothing: no structs, empty delete set.
const EMPTY_UPDATE: &[u8] = &[0, 0];

#[derive(Debug, Clone)]
pub struct Limits {
	/// Sockets in one room.
	pub per_room: usize,
	/// How long an empty room stays in memory.
	pub idle_room: Duration,
	/// Refuse updates once a document has grown this large (bytes of
	/// updates applied since it was loaded, plus what was loaded).
	pub max_doc_bytes: usize,
	/// Frames a socket may queue before it counts as not reading.
	pub queue: usize,
	/// Per socket, per [`Limits::window`]: frames and bytes received.
	pub window: Duration,
	pub max_frames_per_window: u32,
	pub max_bytes_per_window: usize,
	/// Requests that make the server encode the whole document or presence
	/// (sync step 1, awareness query). A client sends one per connection.
	pub max_full_requests_per_window: u32,
}

impl Default for Limits {
	fn default() -> Self {
		Self {
			per_room: 50,
			idle_room: Duration::from_secs(30),
			max_doc_bytes: 64 * 1024 * 1024,
			queue: 512,
			window: Duration::from_secs(10),
			max_frames_per_window: 2_000,
			max_bytes_per_window: 64 * 1024 * 1024,
			max_full_requests_per_window: 20,
		}
	}
}

/// Why a socket is being closed, as a WebSocket close code and reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Close {
	pub code: u16,
	pub reason: &'static str,
}

impl Close {
	pub const UNAUTHORIZED: Self = Self {
		code: 1008,
		reason: "Unauthorized",
	};
	pub const RATE_LIMITED: Self = Self {
		code: 1008,
		reason: "Too many messages",
	};
	pub const MALFORMED: Self = Self {
		code: 1007,
		reason: "Malformed message",
	};
	pub const MESSAGE_TOO_BIG: Self = Self {
		code: 1009,
		reason: "Message too big",
	};
	pub const TOO_LARGE: Self = Self {
		code: 1009,
		reason: "Document too large",
	};
	pub const SLOW: Self = Self {
		code: 1013,
		reason: "Client is not reading",
	};
	pub const ROOM_FULL: Self = Self {
		code: 1013,
		reason: "Room is full",
	};
	pub const UNAVAILABLE: Self = Self {
		code: 1011,
		reason: "Document unavailable",
	};
	pub const RESTARTING: Self = Self {
		code: 1012,
		reason: "Service restarting",
	};
	pub const DELETED: Self = Self {
		code: 1008,
		reason: "Template deleted",
	};
}

/// A socket as the room sees it: where to queue frames, how to make it
/// close.
pub struct Client {
	pub tx: mpsc::Sender<Bytes>,
	pub kick: watch::Sender<Option<Close>>,
}

impl Client {
	fn kick(&self, close: Close) {
		self.kick.send_if_modified(|current| {
			if current.is_some() {
				return false;
			}
			*current = Some(close);
			true
		});
	}

	fn send(&self, frame: Bytes) {
		if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(frame) {
			self.kick(Close::SLOW);
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
	Open,
	/// Being evicted or shut down; nobody may join or edit.
	Closing,
	/// `yrs` panicked inside this document; it is not persisted further.
	Broken,
	/// The template was deleted; pending writes are discarded.
	Deleted,
}

struct RoomState {
	doc: Doc,
	presence: Presence,
	clients: HashMap<ConnId, Client>,
	last_activity: Instant,
	phase: Phase,
	/// Picked by the sweeper or shutdown; set once.
	evicting: bool,
	doc_bytes: usize,
	/// Updates applied but not yet appended to Redis.
	unpersisted: Vec<Vec<u8>>,
	/// Bumped on every applied update; compaction records what it covered.
	generation: u64,
	compacted_generation: u64,
	compact_requested: bool,
}

impl RoomState {
	fn broadcast(&self, frame: &Bytes, except: Option<ConnId>) {
		for (conn, client) in &self.clients {
			if Some(*conn) != except {
				client.send(frame.clone());
			}
		}
	}

	fn kick_all(&self, close: Close) {
		for client in self.clients.values() {
			client.kick(close);
		}
	}
}

pub struct Room {
	pub name: Arc<str>,
	pub organization_id: Arc<str>,
	state: Mutex<RoomState>,
	loaded: OnceCell<()>,
	/// Sockets between finding the room and joining it; the sweeper leaves
	/// such rooms alone.
	joining: AtomicUsize,
	wake: Notify,
	stop: watch::Sender<bool>,
	persister: Mutex<Option<JoinHandle<()>>>,
	/// Fires once the room is out of the registry and fully flushed.
	gone: watch::Sender<bool>,
}

pub enum Admit {
	/// Joined; send these frames first.
	Joined(Vec<Bytes>),
	Full,
	/// Being evicted: wait for [`Room::wait_gone`] and join a fresh room.
	Closing(Client),
}

impl Room {
	fn new(name: Arc<str>, organization_id: Arc<str>) -> Arc<Self> {
		Arc::new(Self {
			name,
			organization_id,
			state: Mutex::new(RoomState {
				doc: Doc::new(),
				presence: Presence::default(),
				clients: HashMap::new(),
				last_activity: Instant::now(),
				phase: Phase::Open,
				evicting: false,
				doc_bytes: 0,
				unpersisted: Vec::new(),
				generation: 0,
				compacted_generation: 0,
				compact_requested: false,
			}),
			loaded: OnceCell::new(),
			joining: AtomicUsize::new(0),
			wake: Notify::new(),
			stop: watch::Sender::new(false),
			persister: Mutex::new(None),
			gone: watch::Sender::new(false),
		})
	}

	fn lock(&self) -> MutexGuard<'_, RoomState> {
		// Every `yrs` call under this lock is behind `catch_unwind`, so a
		// poisoned lock only means a panic elsewhere; the state is usable.
		self.state.lock().unwrap_or_else(|e| e.into_inner())
	}

	/// Loads the stored document once; concurrent joiners wait for the same
	/// load. Starts the persister.
	async fn ensure_loaded(self: &Arc<Self>, redis: &Redis) -> anyhow::Result<()> {
		self.loaded
			.get_or_try_init(|| async {
				let stored = persistence::read(redis, &self.name).await?;
				let parts = stored.decode()?;
				let backlog = stored.update_list()?.len();
				let bytes = parts.iter().map(Vec::len).sum();
				let doc = tokio::task::spawn_blocking(move || {
					let doc = Doc::new();
					persistence::apply_all(&doc, &parts).map(|()| doc)
				})
				.await??;
				{
					let mut state = self.lock();
					state.doc = doc;
					state.doc_bytes = bytes;
					state.compact_requested = backlog >= persistence::MAX_UPDATES_BEFORE_COMPACT;
				}
				let task = tokio::spawn(persist(self.clone(), redis.clone()));
				*self.persister.lock().unwrap_or_else(|e| e.into_inner()) = Some(task);
				if backlog >= persistence::MAX_UPDATES_BEFORE_COMPACT {
					self.wake.notify_one();
				}
				Ok(())
			})
			.await
			.map(|_| ())
	}

	fn admit(&self, conn: ConnId, client: Client, per_room: usize) -> Admit {
		let mut state = self.lock();
		if state.phase != Phase::Open || state.evicting {
			return Admit::Closing(client);
		}
		if state.clients.len() >= per_room {
			return Admit::Full;
		}
		// TS `sendInitialSync`: our state vector (the client answers with
		// what we lack), then everyone's presence.
		let state_vector = catch_unwind(AssertUnwindSafe(|| {
			state.doc.transact().state_vector().encode_v1()
		}));
		let Ok(state_vector) = state_vector else {
			self.break_room(&mut state);
			return Admit::Closing(client);
		};
		let mut frames = vec![protocol::sync_step1(&state_vector)];
		frames.extend(state.presence.encode_live());
		state.clients.insert(conn, client);
		state.last_activity = Instant::now();
		Admit::Joined(frames)
	}

	/// Handles one decoded frame from `sender`. Returns the frames to send
	/// back to it, or why it must close.
	pub fn handle(
		&self,
		sender: &Sender<'_>,
		message: Incoming<'_>,
		limits: &Limits,
	) -> Result<Vec<Bytes>, Close> {
		match message {
			Incoming::SyncStep1(state_vector) => {
				let state_vector =
					persistence::decode_state_vector(state_vector).map_err(|_| Close::MALFORMED)?;
				let mut state = self.lock();
				state.last_activity = Instant::now();
				let diff = catch_unwind(AssertUnwindSafe(|| {
					state
						.doc
						.transact()
						.encode_state_as_update_v1(&state_vector)
				}));
				match diff {
					Ok(diff) => Ok(vec![protocol::sync_step2(&diff)]),
					Err(_) => Err(self.break_room(&mut state)),
				}
			}
			Incoming::Update(bytes) => {
				// Decoding happens outside the lock; only applying holds it.
				let update = persistence::decode_update(bytes).map_err(|_| Close::MALFORMED)?;
				let mut state = self.lock();
				if state.phase != Phase::Open {
					return Err(Close::RESTARTING);
				}
				if state.doc_bytes.saturating_add(bytes.len()) > limits.max_doc_bytes {
					return Err(Close::TOO_LARGE);
				}
				state.last_activity = Instant::now();
				let applied = catch_unwind(AssertUnwindSafe(|| {
					let mut txn = state.doc.transact_mut();
					txn.apply_update(update).map(|()| txn.encode_update_v1())
				}));
				let effective = match applied {
					Ok(Ok(effective)) => effective,
					Ok(Err(_)) => return Err(Close::MALFORMED),
					Err(_) => return Err(self.break_room(&mut state)),
				};
				if effective != EMPTY_UPDATE {
					state.doc_bytes += effective.len();
					state.generation += 1;
					state.broadcast(&protocol::sync_update(&effective), Some(sender.conn));
					state.unpersisted.push(effective);
					drop(state);
					self.wake.notify_one();
				}
				Ok(Vec::new())
			}
			Incoming::Awareness(entries) => {
				let mut state = self.lock();
				state.last_activity = Instant::now();
				let changed = state.presence.apply(sender, &entries);
				if let Some(frame) = state.presence.encode(&changed) {
					// To the sender too, as the y-websocket server does: it is
					// what keeps a lone client's 30 s reconnect timer fed.
					state.broadcast(&frame, None);
				}
				Ok(Vec::new())
			}
			Incoming::QueryAwareness => {
				let state = self.lock();
				Ok(state.presence.encode_live().into_iter().collect())
			}
			Incoming::Other(_) => Ok(Vec::new()),
		}
	}

	/// Marks the room unusable after a `yrs` panic: everyone is dropped and
	/// the document is not compacted from what may be a corrupt state.
	fn break_room(&self, state: &mut RoomState) -> Close {
		tracing::error!(room = %self.name, "[collab] yrs panicked; closing the room");
		state.phase = Phase::Broken;
		state.kick_all(Close::UNAVAILABLE);
		Close::UNAVAILABLE
	}

	/// Removes a socket and clears its presence for the others.
	pub fn leave(&self, conn: ConnId) -> usize {
		let mut state = self.lock();
		state.clients.remove(&conn);
		let removed = state.presence.leave(conn);
		if let Some(frame) = state.presence.encode(&removed) {
			state.broadcast(&frame, None);
		}
		state.last_activity = Instant::now();
		state.clients.len()
	}

	pub fn client_count(&self) -> usize {
		self.lock().clients.len()
	}

	/// Sockets and last activity, for the room admin routes; `None` until
	/// the stored document is loaded (the room is not live yet).
	pub(super) fn activity(&self) -> Option<(usize, Instant)> {
		self.loaded.initialized().then(|| {
			let state = self.lock();
			(state.clients.len(), state.last_activity)
		})
	}

	/// The full document (`Y.encodeStateAsUpdate`) and the socket count;
	/// `None` when the room is not loaded, or broken or deleted (its state
	/// is not to be written anywhere).
	pub(super) fn full_state(&self) -> Option<(Vec<u8>, usize)> {
		if !self.loaded.initialized() {
			return None;
		}
		let mut state = self.lock();
		if matches!(state.phase, Phase::Broken | Phase::Deleted) {
			return None;
		}
		let encoded = catch_unwind(AssertUnwindSafe(|| {
			state
				.doc
				.transact()
				.encode_state_as_update_v1(&StateVector::default())
		}));
		match encoded {
			Ok(update) => Some((update, state.clients.len())),
			Err(_) => {
				self.break_room(&mut state);
				None
			}
		}
	}

	async fn wait_gone(&self) {
		let mut gone = self.gone.subscribe();
		let _ = gone.wait_for(|gone| *gone).await;
	}

	/// Stops the persister (which flushes and compacts) and waits for it.
	async fn finish(&self, timeout: Duration) {
		self.stop.send_replace(true);
		self.wake.notify_one();
		let task = self
			.persister
			.lock()
			.unwrap_or_else(|e| e.into_inner())
			.take();
		if let Some(task) = task
			&& tokio::time::timeout(timeout, task).await.is_err()
		{
			tracing::error!(room = %self.name, "[collab] persister did not finish in time; unflushed updates are lost from this process");
		}
	}
}

/// The room's persister: appends what was applied, in order, compacting
/// when the list passes 100 entries, until the room stops; then flushes and
/// compacts once more.
async fn persist(room: Arc<Room>, redis: Redis) {
	let mut stop = room.stop.subscribe();
	let mut backoff = Duration::from_millis(250);
	loop {
		let stopping = *stop.borrow_and_update();
		if !stopping {
			tokio::select! {
				() = room.wake.notified() => {},
				_ = stop.changed() => {},
			}
		}
		let stopping = *stop.borrow();
		match flush(&room, &redis).await {
			Ok(()) => backoff = Duration::from_millis(250),
			Err(e) => {
				tracing::error!(room = %room.name, error = %e, "[collab] failed to persist Yjs updates; retrying");
				if stopping {
					// One more try below, then give up: the clients still hold
					// these edits and send them again when they reconnect.
					tokio::time::sleep(backoff).await;
					if let Err(e) = flush(&room, &redis).await {
						tracing::error!(room = %room.name, error = %e, "[collab] giving up on unpersisted Yjs updates");
					}
				} else {
					tokio::time::sleep(backoff).await;
					backoff = (backoff * 2).min(Duration::from_secs(30));
					room.wake.notify_one();
					continue;
				}
			}
		}
		let (compact, live, generation) = {
			let mut state = room.lock();
			let usable = matches!(state.phase, Phase::Open | Phase::Closing);
			let dirty = state.generation != state.compacted_generation;
			let wanted = state.compact_requested || (stopping && dirty);
			state.compact_requested = false;
			if usable && wanted {
				let live = catch_unwind(AssertUnwindSafe(|| {
					state
						.doc
						.transact()
						.encode_state_as_update_v1(&StateVector::default())
				}))
				.ok();
				(live.is_some(), live, state.generation)
			} else {
				(false, None, state.generation)
			}
		};
		if compact {
			match persistence::compact(&redis, &room.name, live).await {
				Ok(Compacted::Done) => {
					let mut state = room.lock();
					state.compacted_generation = state.compacted_generation.max(generation);
				}
				Ok(Compacted::Contended) => {
					tracing::warn!(room = %room.name, "[collab] Yjs compaction contended");
				}
				Err(e) => {
					tracing::error!(room = %room.name, error = %e, "[collab] Yjs compaction failed; the update list is left as is");
				}
			}
		}
		if stopping {
			return;
		}
	}
}

/// Appends everything waiting, merged into one update.
async fn flush(room: &Room, redis: &Redis) -> anyhow::Result<()> {
	let pending = {
		let mut state = room.lock();
		if state.phase == Phase::Deleted {
			state.unpersisted.clear();
			return Ok(());
		}
		std::mem::take(&mut state.unpersisted)
	};
	if pending.is_empty() {
		return Ok(());
	}
	let merged = if pending.len() == 1 {
		Ok(pending[0].clone())
	} else {
		let parts = pending.clone();
		tokio::task::spawn_blocking(move || persistence::merge_incremental(&parts))
			.await
			.map_err(anyhow::Error::from)
			.and_then(|merged| merged)
	};
	let result = match merged {
		Ok(merged) => persistence::append(redis, &room.name, &merged).await,
		Err(e) => Err(e),
	};
	match result {
		Ok(length) => {
			if length >= persistence::MAX_UPDATES_BEFORE_COMPACT {
				room.lock().compact_requested = true;
			}
			Ok(())
		}
		Err(e) => {
			// Put them back in front of anything applied meanwhile.
			let mut state = room.lock();
			let newer = std::mem::replace(&mut state.unpersisted, pending);
			state.unpersisted.extend(newer);
			Err(e)
		}
	}
}

/// Every room of this process, plus the socket caps.
pub struct Hub {
	rooms: Mutex<HashMap<Arc<str>, Arc<Room>>>,
	pub ws: WsConfig,
	pub sockets: Arc<WsSockets>,
	pub limits: Limits,
	closing: AtomicBool,
	next_conn: AtomicU64,
}

pub enum JoinError {
	ShuttingDown,
	Full,
	/// The stored document could not be loaded.
	Unavailable(anyhow::Error),
	/// A room of this name exists for another organization. Template ids
	/// are unique, so this is a bug or an attack; refuse.
	WrongOrganization,
}

impl Hub {
	pub fn new(ws: WsConfig, limits: Limits) -> Arc<Self> {
		let sockets = ws.sockets();
		Arc::new(Self {
			rooms: Mutex::default(),
			ws,
			sockets,
			limits,
			closing: AtomicBool::new(false),
			next_conn: AtomicU64::new(1),
		})
	}

	fn rooms(&self) -> MutexGuard<'_, HashMap<Arc<str>, Arc<Room>>> {
		self.rooms.lock().unwrap_or_else(|e| e.into_inner())
	}

	/// A loaded room with a document, as if a socket had opened it.
	#[cfg(test)]
	pub(super) fn insert_loaded(&self, name: &str, organization_id: &str, doc: Doc) -> Arc<Room> {
		let room = Room::new(Arc::from(name), Arc::from(organization_id));
		room.lock().doc = doc;
		room.loaded.set(()).ok();
		self.rooms().insert(Arc::from(name), room.clone());
		room
	}

	/// Puts a test client in a room.
	#[cfg(test)]
	pub(super) fn admit_for_test(room: &Room, conn: ConnId, client: Client) -> bool {
		matches!(room.admit(conn, client, usize::MAX), Admit::Joined(_))
	}

	pub(super) fn find(&self, name: &str) -> Option<Arc<Room>> {
		self.rooms().get(name).cloned()
	}

	pub(super) fn of_organization(&self, organization_id: &str) -> Vec<Arc<Room>> {
		self.rooms()
			.values()
			.filter(|room| &*room.organization_id == organization_id)
			.cloned()
			.collect()
	}

	pub fn next_conn(&self) -> ConnId {
		self.next_conn.fetch_add(1, Ordering::Relaxed)
	}

	pub fn is_closing(&self) -> bool {
		self.closing.load(Ordering::Acquire)
	}

	/// Whether a room is already at its socket cap (checked before the
	/// upgrade so the client gets a 429; [`Hub::join`] enforces it).
	pub fn room_is_full(&self, name: &str) -> bool {
		let room = self.rooms().get(name).cloned();
		room.is_some_and(|room| room.client_count() >= self.limits.per_room)
	}

	/// Puts a socket in the room `name`, creating and loading the room if
	/// needed. Returns the room and the frames to send first.
	pub async fn join(
		&self,
		redis: &Redis,
		name: &str,
		organization_id: &str,
		conn: ConnId,
		mut client: Client,
	) -> Result<(Arc<Room>, Vec<Bytes>), JoinError> {
		loop {
			if self.is_closing() {
				return Err(JoinError::ShuttingDown);
			}
			let room = {
				let mut rooms = self.rooms();
				let room = rooms
					.entry(Arc::from(name))
					.or_insert_with(|| Room::new(Arc::from(name), Arc::from(organization_id)))
					.clone();
				room.joining.fetch_add(1, Ordering::AcqRel);
				room
			};
			let loaded = if &*room.organization_id != organization_id {
				Err(JoinError::WrongOrganization)
			} else {
				room.ensure_loaded(redis)
					.await
					.map_err(JoinError::Unavailable)
			};
			let admitted = loaded.map(|()| room.admit(conn, client, self.limits.per_room));
			room.joining.fetch_sub(1, Ordering::AcqRel);
			match admitted? {
				Admit::Joined(frames) => return Ok((room, frames)),
				Admit::Full => return Err(JoinError::Full),
				Admit::Closing(returned) => {
					client = returned;
					room.wait_gone().await;
				}
			}
		}
	}

	/// Evicts rooms that have been empty for [`Limits::idle_room`], and
	/// empty broken or deleted rooms at once.
	pub async fn sweep(&self) {
		let idle: Vec<Arc<Room>> = self
			.rooms()
			.values()
			.filter(|room| room.joining.load(Ordering::Acquire) == 0)
			.filter(|room| {
				let mut state = room.lock();
				let expired = state.phase != Phase::Open
					|| state.last_activity.elapsed() >= self.limits.idle_room;
				let evict = !state.evicting && state.clients.is_empty() && expired;
				if evict {
					state.evicting = true;
				}
				evict
			})
			.cloned()
			.collect();
		for room in idle {
			self.evict(&room, Duration::from_secs(30)).await;
		}
	}

	async fn evict(&self, room: &Arc<Room>, timeout: Duration) {
		room.finish(timeout).await;
		{
			let mut rooms = self.rooms();
			if rooms.get(&room.name).is_some_and(|r| Arc::ptr_eq(r, room)) {
				rooms.remove(&room.name);
			}
		}
		room.gone.send_replace(true);
		tracing::info!(room = %room.name, "[collab] room closed");
	}

	/// Closes every socket and flushes every room. New sockets are refused
	/// from the first moment.
	pub async fn shutdown(&self, timeout: Duration) {
		self.closing.store(true, Ordering::Release);
		let rooms: Vec<Arc<Room>> = self.rooms().values().cloned().collect();
		for room in &rooms {
			let mut state = room.lock();
			if state.phase == Phase::Open {
				state.phase = Phase::Closing;
			}
			state.evicting = true;
			state.kick_all(Close::RESTARTING);
		}
		let flushes = rooms.iter().map(|room| self.evict(room, timeout));
		futures_util::future::join_all(flushes).await;
	}

	/// For a deleted template: closes its sockets, discards what was not
	/// written yet and deletes the stored Yjs document (the TS service left
	/// both behind). Call it from the delete route after the soft delete.
	pub async fn template_deleted(&self, redis: &Redis, name: &str) -> anyhow::Result<()> {
		let room = self.rooms().get(name).cloned();
		if let Some(room) = room {
			{
				let mut state = room.lock();
				state.phase = Phase::Deleted;
				state.evicting = true;
				state.unpersisted.clear();
				state.kick_all(Close::DELETED);
			}
			self.evict(&room, Duration::from_secs(10)).await;
		}
		persistence::delete(redis, name).await
	}
}

#[cfg(test)]
mod tests {
	use yrs::{GetString, Text, updates::decoder::Decode};

	use super::*;

	struct TestClient {
		rx: mpsc::Receiver<Bytes>,
		kicked: watch::Receiver<Option<Close>>,
	}

	fn client(queue: usize) -> (Client, TestClient) {
		let (tx, rx) = mpsc::channel(queue);
		let (kick, kicked) = watch::channel(None);
		(Client { tx, kick }, TestClient { rx, kicked })
	}

	fn joined(room: &Room, conn: ConnId, queue: usize) -> TestClient {
		let (c, t) = client(queue);
		match room.admit(conn, c, 10) {
			Admit::Joined(frames) => assert!(!frames.is_empty()),
			_ => panic!("not admitted"),
		}
		t
	}

	fn edit(client_id: u64, s: &str) -> Vec<u8> {
		let doc = Doc::with_client_id(client_id);
		let text = doc.get_or_insert_text("t");
		let mut txn = doc.transact_mut();
		text.push(&mut txn, s);
		txn.encode_update_v1()
	}

	fn sender(conn: ConnId, identity: &Arc<str>) -> Sender<'_> {
		Sender {
			conn,
			identity,
			profile: None,
		}
	}

	#[test]
	fn updates_reach_the_others_and_the_persister() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let limits = Limits::default();
		let mut a = joined(&room, 1, 8);
		let mut b = joined(&room, 2, 8);
		let alice: Arc<str> = "user:a".into();
		let update = edit(100, "hello");
		let replies = room
			.handle(&sender(1, &alice), Incoming::Update(&update), &limits)
			.unwrap();
		assert!(replies.is_empty());
		let relayed = b.rx.try_recv().unwrap();
		let Ok(Incoming::Update(bytes)) = protocol::decode(&relayed) else {
			panic!("not an update");
		};
		let replica = Doc::new();
		persistence::apply_all(&replica, &[bytes.to_vec()]).unwrap();
		assert_eq!(
			replica
				.get_or_insert_text("t")
				.get_string(&replica.transact()),
			"hello"
		);
		assert!(a.rx.try_recv().is_err(), "echoed to the sender");
		assert_eq!(room.lock().unpersisted.len(), 1);
		// The same update again changes nothing: not relayed, not stored.
		room.handle(&sender(1, &alice), Incoming::Update(&update), &limits)
			.unwrap();
		assert!(b.rx.try_recv().is_err());
		assert_eq!(room.lock().unpersisted.len(), 1);
	}

	#[test]
	fn sync_step1_gets_what_the_client_lacks() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let limits = Limits::default();
		let _a = joined(&room, 1, 8);
		let alice: Arc<str> = "user:a".into();
		room.handle(
			&sender(1, &alice),
			Incoming::Update(&edit(5, "abc")),
			&limits,
		)
		.unwrap();
		let empty_sv = StateVector::default().encode_v1();
		let replies = room
			.handle(&sender(1, &alice), Incoming::SyncStep1(&empty_sv), &limits)
			.unwrap();
		let Ok(Incoming::Update(diff)) = protocol::decode(&replies[0]) else {
			panic!("not a step 2");
		};
		assert!(yrs::Update::decode_v1(diff).is_ok());
		assert_eq!(replies[0][1], 1, "sync step 2");
	}

	#[test]
	fn awareness_goes_to_everyone_including_the_sender() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let limits = Limits::default();
		let mut a = joined(&room, 1, 8);
		let mut b = joined(&room, 2, 8);
		let alice: Arc<str> = "user:a".into();
		let frame = protocol::awareness([(9u64, 1u64, "{}")].into_iter());
		let Ok(message) = protocol::decode(&frame) else {
			panic!();
		};
		room.handle(&sender(1, &alice), message, &limits).unwrap();
		assert!(a.rx.try_recv().is_ok());
		assert!(b.rx.try_recv().is_ok());
		// Leaving clears it for the rest.
		room.leave(1);
		assert!(b.rx.try_recv().is_ok());
	}

	#[test]
	fn garbage_closes_the_socket_but_not_the_room() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let limits = Limits::default();
		let _a = joined(&room, 1, 8);
		let alice: Arc<str> = "user:a".into();
		for bad in [&[0xffu8, 0xff, 0xff][..], &[1, 200, 200, 200, 200, 1, 0]] {
			assert_eq!(
				room.handle(&sender(1, &alice), Incoming::Update(bad), &limits),
				Err(Close::MALFORMED)
			);
		}
		assert_eq!(
			room.handle(&sender(1, &alice), Incoming::SyncStep1(&[5, 1]), &limits),
			Err(Close::MALFORMED)
		);
		assert!(
			room.handle(
				&sender(1, &alice),
				Incoming::Update(&edit(5, "ok")),
				&limits
			)
			.is_ok()
		);
		assert_eq!(room.lock().phase, Phase::Open);
	}

	#[test]
	fn caps_size_and_kicks_slow_readers() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let limits = Limits {
			max_doc_bytes: 64,
			..Limits::default()
		};
		let _a = joined(&room, 1, 8);
		let b = joined(&room, 2, 1);
		let alice: Arc<str> = "user:a".into();
		room.handle(&sender(1, &alice), Incoming::Update(&edit(1, "x")), &limits)
			.unwrap();
		room.handle(&sender(1, &alice), Incoming::Update(&edit(2, "y")), &limits)
			.unwrap();
		assert_eq!(*b.kicked.borrow(), Some(Close::SLOW));
		let big = edit(3, &"z".repeat(100));
		assert_eq!(
			room.handle(&sender(1, &alice), Incoming::Update(&big), &limits),
			Err(Close::TOO_LARGE)
		);
	}

	#[test]
	fn admission_respects_the_room_cap_and_closing() {
		let room = Room::new("tmpl_1".into(), "org".into());
		let (c1, _t1) = client(1);
		let (c2, _t2) = client(1);
		assert!(matches!(room.admit(1, c1, 1), Admit::Joined(_)));
		assert!(matches!(room.admit(2, c2, 1), Admit::Full));
		room.lock().evicting = true;
		let (c3, _t3) = client(1);
		assert!(matches!(room.admit(3, c3, 10), Admit::Closing(_)));
	}
}
