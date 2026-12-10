//! Background work, no HTTP: NATS subscribers and cron jobs.
//!
//! Subscribers (queue groups as in TS, so each group gets every message once
//! across replicas):
//! - `log.created` (`logs-worker`) → `activity_log`, API keys redacted.
//! - `kumomta.event` (`logs-kumomta-worker`) → `email_event` and
//!   `email_log.status`; publishes `email.failed`.
//! - `kumomta.event` (`logs-reputation-worker`) → per-domain reputation;
//!   publishes `abuse.suspected` and `reputation.notice`.
//! - `email.*` (no queue group) → live updates for this instance's
//!   WebSocket clients.
//!
//! Crons (UTC): see [`cron`].
//!
//! The shared subscriber runs handlers concurrently; [`kumomta`],
//! [`reputation`] and [`cron::reconcile_pending`] explain how each keeps
//! the outcome of in-order processing.

pub mod audit_log;
pub mod cron;
pub mod email_live;
pub mod kumomta;
pub mod kumomta_event;
pub mod log_subscriber;
pub mod redact;
pub mod reputation;

use std::{sync::Arc, time::Duration};

use reloop_service::bus::{Bus, events};
use sqlx::PgPool;

use crate::{app::AppState, config::Config, live::LiveHub};

/// What the subscribers and crons share.
pub struct IngestContext {
	pub db: PgPool,
	pub bus: Bus,
	pub live: LiveHub,
	pub config: Arc<Config>,
}

impl From<&AppState> for IngestContext {
	fn from(state: &AppState) -> Self {
		Self {
			db: state.db.clone(),
			bus: state.bus.clone(),
			live: state.live.clone(),
			config: state.config.clone(),
		}
	}
}

/// The JetStream stream that keeps Kumo records for durable consumers;
/// declared here because the TS logs service declared it at startup.
const KUMOMTA_STREAM: &str = "kumomta-events";
const ENSURE_STREAM_ATTEMPTS: u32 = 6;
const ENSURE_STREAM_FIRST_RETRY: Duration = Duration::from_secs(1);

/// Registers every subscriber and cron job and declares the Kumo stream.
/// Returns immediately; the tasks run for the life of the runtime and
/// survive NATS / Postgres outages.
pub fn start(ctx: IngestContext) {
	let ctx = Arc::new(ctx);
	tokio::spawn(ensure_kumomta_stream(ctx.bus.clone()));
	subscribe(&ctx);
	cron::spawn_all(&ctx);
}

fn subscribe(ctx: &Arc<IngestContext>) {
	let log_ctx = ctx.clone();
	ctx.bus.subscribe(
		events::LOG_CREATED,
		Some(log_subscriber::QUEUE),
		move |payload: log_subscriber::LogCreatedPayload| {
			let ctx = log_ctx.clone();
			async move { log_subscriber::handle(&ctx, payload).await }
		},
	);

	let kumomta_ctx = ctx.clone();
	ctx.bus.subscribe(
		events::KUMOMTA_EVENT,
		Some(kumomta::QUEUE),
		move |event: kumomta_event::KumomtaEvent| {
			let ctx = kumomta_ctx.clone();
			async move { kumomta::handle(&ctx, event).await }
		},
	);

	let reputation_ctx = ctx.clone();
	ctx.bus.subscribe(
		events::KUMOMTA_EVENT,
		Some(reputation::QUEUE),
		move |event: kumomta_event::KumomtaEvent| {
			let ctx = reputation_ctx.clone();
			async move { reputation::handle(&ctx, event).await }
		},
	);

	email_live::subscribe(&ctx.bus, &ctx.db, &ctx.live);
	tracing::info!("Subscribers initialized");
}

/// `bus.ensureStream("kumomta-events", ["kumomta.event"])`, retried with
/// backoff while NATS is coming up. Never fatal: the subscribers above use
/// core NATS and work without the stream.
async fn ensure_kumomta_stream(bus: Bus) {
	let mut wait = ENSURE_STREAM_FIRST_RETRY;
	for attempt in 1..=ENSURE_STREAM_ATTEMPTS {
		match bus
			.ensure_stream(KUMOMTA_STREAM, &[events::KUMOMTA_EVENT])
			.await
		{
			Ok(_) => return,
			Err(error) if attempt < ENSURE_STREAM_ATTEMPTS => {
				tracing::warn!(
					stream = KUMOMTA_STREAM,
					attempt,
					error = format!("{error:#}"),
					"JetStream stream not ensured yet; retrying"
				);
				tokio::time::sleep(wait).await;
				wait *= 2;
			}
			Err(error) => tracing::error!(
				stream = KUMOMTA_STREAM,
				error = format!("{error:#}"),
				"Could not ensure JetStream stream"
			),
		}
	}
}
