//! Boot: env → telemetry → config checks → state → startup checks → serve.

use std::sync::Arc;

use be_contacts::{app::PREFIX, config::Config, state::AppState};
use reloop_service::{bus::events, middleware::rate_limit::RateLimit};

/// JetStream stream the Kumo records are captured in (`ensureStream` in
/// the TS loader). The logs service creates it too; creating it twice is
/// a no-op.
const KUMOMTA_STREAM: &str = "kumomta-events";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
	dotenvy::dotenv().ok();
	let telemetry = reloop_service::telemetry::init("contacts");

	let config = Arc::new(Config::from_env());
	// Fatal, like the TS boot check: a public default secret would let
	// anyone forge unsubscribes or export download links.
	config.validate()?;
	let state = be_contacts::build_state(config.clone())?;

	// In the background, so the server comes up even when a dependency is down.
	tokio::spawn(startup_checks(state.clone()));
	be_contacts::export::cleanup::spawn(state.clone());
	be_contacts::subscribers::spawn(state.clone());

	let app = reloop_service::server::build(
		PREFIX,
		be_contacts::app::router(&state.redis),
		RateLimit::from_env(state.redis.clone()),
		state,
	);
	tracing::info!(
		"Contacts Service is running on http://localhost:{}{PREFIX} (base {}{PREFIX})",
		config.port,
		config.base_url
	);
	let served = reloop_service::server::serve(app, config.port).await;
	telemetry.shutdown().await;
	served
}

/// Connects to Redis, Postgres, NATS and S3. Failures are logged, not
/// fatal; `/health` reports Redis and Postgres.
async fn startup_checks(state: AppState) {
	let result = async {
		state.redis.ping().await?;
		tracing::info!("Redis connected");
		reloop_service::db::ping(&state.db).await?;
		tracing::info!("Postgres connected");
		state.bus.ping().await?;
		tracing::info!("NATS connected");
		state
			.bus
			.ensure_stream(KUMOMTA_STREAM, &[events::KUMOMTA_EVENT])
			.await?;
		tracing::info!("NATS kumomta-events JetStream ready");
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::error!(error = %format!("{error:#}"), "Error during service initialization");
	}
	if state.config.s3.public_url.is_some() && state.storage.bucket() == state.config.s3.bucket {
		tracing::warn!(
			"S3_PUBLIC_URL is set without a separate S3_PRIVATE_BUCKET; if S3_BUCKET is public as a whole (Cloudflare R2), so are emailed contact exports"
		);
	}
	// Only emailed exports need S3; report it without failing the rest.
	match state.storage.head_bucket().await {
		Ok(()) => tracing::info!(bucket = state.storage.bucket(), "S3 bucket reachable"),
		Err(error) => {
			tracing::error!(error = %format!("{error:#}"), "S3 bucket not reachable; emailed exports will fail")
		}
	}
}
