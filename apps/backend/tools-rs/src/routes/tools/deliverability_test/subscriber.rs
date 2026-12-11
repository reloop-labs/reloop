//! `deliverability-inbound.subscriber.ts`: messages KumoMTA receives are
//! published on `kumomta.inbound_received`; the ones addressed to a tester
//! mailbox are analyzed. Queue group `tools-deliverability-inbound`, so one
//! instance (TS or Rust, during cutover) takes each message; a Message-ID
//! seen in the last 60 s is skipped.

use std::{
	collections::HashMap,
	sync::{Arc, Mutex},
	time::{Duration, Instant},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{
	analyzer::{Network, dns::PublicDns},
	session::{dedupe_key, process_inbound},
};
use crate::{routes::tools::blocklist_check::query::DnsblLookups, state::AppState};

const SUBJECT: &str = "kumomta.inbound_received";
const QUEUE: &str = "tools-deliverability-inbound";
const DEDUPE_WINDOW: Duration = Duration::from_secs(60);
/// Keys remembered at most (each is a 32-byte hash).
const MAX_DEDUPE_KEYS: usize = 50_000;

#[derive(Deserialize)]
struct InboundPayload {
	#[serde(rename = "rawMessage", default)]
	raw_message: Option<String>,
}

/// Recently seen messages, by a hash of their dedupe key.
#[derive(Default)]
struct Seen(Mutex<HashMap<[u8; 32], Instant>>);

impl Seen {
	/// True if `key` was seen within the window; records it otherwise.
	fn check_and_insert(&self, key: &str) -> bool {
		let digest: [u8; 32] = Sha256::digest(key.as_bytes()).into();
		let now = Instant::now();
		let Ok(mut seen) = self.0.lock() else {
			return false;
		};
		if seen
			.get(&digest)
			.is_some_and(|at| now.duration_since(*at) < DEDUPE_WINDOW)
		{
			return true;
		}
		if seen.len() >= MAX_DEDUPE_KEYS {
			seen.retain(|_, at| now.duration_since(*at) < DEDUPE_WINDOW);
		}
		if seen.len() < MAX_DEDUPE_KEYS {
			seen.insert(digest, now);
		}
		false
	}
}

/// The fast filter: only mail that can be for a tester address.
fn for_tester(raw: &str, tester_email: &str, tester_domain: &str) -> bool {
	let tester_user = tester_email.split('@').next().unwrap_or_default();
	(!tester_domain.is_empty() && raw.contains(tester_domain))
		|| (!tester_user.is_empty() && raw.contains(tester_user))
		|| raw.contains("mail-test.")
		|| raw.contains("mailtest.")
}

/// Starts the subscription in the background (it retries while NATS is
/// down). Call once at boot.
pub fn start(state: AppState) {
	tracing::info!("Initializing Deliverability Tester inbound email subscriber");
	let seen = Arc::new(Seen::default());
	let bus = state.bus.clone();
	bus.subscribe(SUBJECT, Some(QUEUE), move |payload: InboundPayload| {
		let state = state.clone();
		let seen = seen.clone();
		async move {
			let raw = payload.raw_message.unwrap_or_default();
			if raw.is_empty()
				|| !for_tester(
					&raw,
					&state.config.tester_email,
					&state.config.tester_domain,
				) {
				return Ok(());
			}
			if seen.check_and_insert(&dedupe_key(&raw)) {
				return Ok(());
			}
			tracing::info!("Processing inbound email for deliverability tester");
			let dns = PublicDns::new(&state.dns);
			let dnsbl = DnsblLookups::new(&state.dnsbl.0);
			let result = process_inbound(
				&state.cache,
				Network {
					dns: &dns,
					dnsbl: &dnsbl,
					dqs_key: state.config.spamhaus_dqs_key.as_deref(),
					prober: state.http,
				},
				raw,
			)
			.await;
			if result.success {
				// Never the token: it is the session's only secret.
				tracing::info!("Successfully processed deliverability test");
			}
			Ok(())
		}
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn filters_and_dedupes() {
		assert!(for_tester("To: x@mail-test.reloop.email", "", ""));
		assert!(for_tester(
			"To: pluto+test-1@x.example",
			"pluto@x.example",
			""
		));
		assert!(!for_tester("To: someone@example.com", "", ""));
		let seen = Seen::default();
		assert!(!seen.check_and_insert("<a@b>"));
		assert!(seen.check_and_insert("<a@b>"));
		assert!(!seen.check_and_insert("<c@d>"));
	}
}
