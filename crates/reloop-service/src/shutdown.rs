//! Process-wide shutdown signal. [`crate::server::serve`] fires it on
//! SIGINT / SIGTERM, before graceful shutdown waits for open connections.
//! Long-lived responses (SSE, see [`crate::sse`]) end when it fires;
//! otherwise graceful shutdown would wait on them forever.

use std::sync::LazyLock;

use tokio::sync::watch;

static SHUTDOWN: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::Sender::new(false));

/// Fires the signal. Idempotent.
pub fn trigger() {
	SHUTDOWN.send_replace(true);
}

pub fn is_triggered() -> bool {
	*SHUTDOWN.borrow()
}

/// Resolves once the signal has fired (immediately if it already has).
pub async fn wait() {
	let mut receiver = SHUTDOWN.subscribe();
	// The sender lives in a static and is never dropped.
	let _ = receiver.wait_for(|fired| *fired).await;
}
