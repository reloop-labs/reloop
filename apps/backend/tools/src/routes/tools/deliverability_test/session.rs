//! Test sessions (`deliverability-test.controllers.ts`): 128-bit tokens,
//! the two Redis records per session, finding the session an inbound
//! message is for, and running the analysis.
//!
//! The token is the only secret behind a session: whoever knows it can read
//! the report or overwrite it by mailing the tester address. So it is never
//! logged, compared in constant time, and only exact 32-hex tokens from the
//! recipient headers are looked up (at most three per message). Sessions
//! from before 128-bit tokens (8 hex) can still be polled until they expire,
//! but no message completes them.

use std::{future::Future, sync::LazyLock};

use regex::Regex;
use reloop_service::cache::RedisCache;
use serde_json::Value;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

use super::{
	analyzer::{self, Network, dns::AnalyzerDns, links::Prober},
	js::{is_ws, len16, slice16, trim},
	report::{GetSessionResponse, IngestResult, Session, SessionStatus},
};
use crate::{
	config::limits::{MAX_INTERNAL_INJECT_BYTES, TEST_SESSION_TTL_SECONDS},
	routes::tools::{blocklist_check::query::DnsblDns, temp_email_checker::js::iso_now},
};

/// At most this many tokens are looked up per inbound message.
const MAX_TOKEN_CANDIDATES: usize = 3;
/// Only the start of the message is scanned for headers (UTF-16 units).
const MAX_HEADER_SCAN_CHARS: usize = 64 * 1024;
/// Analyses running at once in this process. A message can be 10 MB and
/// its parse holds a few copies, so this bounds memory under a burst.
const MAX_CONCURRENT_ANALYSES: usize = 4;

static ANALYSES: Semaphore = Semaphore::const_new(MAX_CONCURRENT_ANALYSES);

/// A new raw token: 128 random bits as 32 hex characters.
pub fn generate_token() -> String {
	hex::encode(rand::random::<[u8; 16]>())
}

/// Constant-time equality (`tokensMatch`); the length is not secret.
pub fn tokens_match(actual: &str, expected: &str) -> bool {
	actual.len() == expected.len() && bool::from(actual.as_bytes().ct_eq(expected.as_bytes()))
}

fn is_hex(s: &str, len: usize) -> bool {
	s.len() == len && s.bytes().all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9'))
}

/// `POLLABLE_TOKEN_HEX`: 8 (pre-128-bit) or 32 lowercase hex characters.
pub fn is_pollable(raw: &str) -> bool {
	is_hex(raw, 8) || is_hex(raw, 32)
}

/// `normalizeToken`: the raw hex from `test-<hex>`, an address
/// (`user+test-<hex>@domain`) or the hex alone.
pub fn normalize_token(input: &str) -> String {
	let lower = trim(input).to_lowercase();
	let mut cleaned = slice16(&lower, 320).to_string();
	if cleaned.contains('@') {
		let local = cleaned.split('@').next().unwrap_or_default();
		if !local.is_empty() {
			cleaned = local.to_string();
		}
	}
	if cleaned.contains('+') {
		let tag = cleaned.split('+').nth(1).unwrap_or_default();
		if !tag.is_empty() {
			cleaned = tag.to_string();
		}
	}
	for prefix in ["test-", "test_"] {
		if let Some(rest) = cleaned.strip_prefix(prefix) {
			return rest.to_string();
		}
	}
	cleaned
}

/// `buildTesterAddress`.
pub fn tester_address(token: &str, tester_email: &str, tester_domain: &str) -> String {
	if tester_email.contains('@') {
		let mut parts = tester_email.split('@');
		let user = parts.next().unwrap_or_default();
		let domain = parts.next().unwrap_or_default();
		return format!("{user}+{token}@{domain}");
	}
	let domain = if tester_domain.is_empty() {
		"mail-test.reloop.email"
	} else {
		tester_domain
	};
	format!("{token}@{domain}")
}

/// The unfolded header block from the first 64K characters.
fn header_lines(raw: &str) -> Vec<String> {
	let head = slice16(raw, MAX_HEADER_SCAN_CHARS);
	// `head.search(/\r?\n\r?\n/)`
	let bytes = head.as_bytes();
	let mut blank = None;
	for (j, &b) in bytes.iter().enumerate() {
		if b != b'\n' {
			continue;
		}
		let next = &bytes[j + 1..];
		if next.first() == Some(&b'\n') || next.starts_with(b"\r\n") {
			blank = Some(if j > 0 && bytes[j - 1] == b'\r' {
				j - 1
			} else {
				j
			});
			break;
		}
	}
	let block = &head[..blank.unwrap_or(head.len())];
	let mut lines: Vec<String> = Vec::new();
	for line in block.split('\n') {
		let line = line.strip_suffix('\r').unwrap_or(line);
		if (line.starts_with(' ') || line.starts_with('\t'))
			&& let Some(last) = lines.last_mut()
		{
			last.push(' ');
			last.push_str(trim(line));
			continue;
		}
		lines.push(line.to_string());
	}
	lines
}

/// Where the tester address can appear: the recipient headers, plus
/// Received (`for <addr>`) because some hops rewrite To: to the mailbox.
const RECIPIENT_HEADERS: &[&str] = &[
	"x-original-to",
	"x-forwarded-to",
	"envelope-to",
	"delivered-to",
	"to",
	"received",
];

static TOKEN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)test-([a-f0-9]{32})").expect("valid token pattern"));

/// `collectTesterTokenCandidates`: up to three 128-bit raw tokens from the
/// recipient headers, in header order.
pub fn token_candidates(raw: &str) -> Vec<String> {
	let mut candidates: Vec<String> = Vec::new();
	for line in header_lines(raw) {
		let Some(colon) = line.find(':').filter(|c| *c > 0) else {
			continue;
		};
		let name = trim(&line[..colon]).to_lowercase();
		if !RECIPIENT_HEADERS.contains(&name.as_str()) {
			continue;
		}
		for found in TOKEN.captures_iter(&line) {
			let (Some(whole), Some(hex)) = (found.get(0), found.get(1)) else {
				continue;
			};
			// `(?![a-f0-9])`, case-insensitively.
			if line[whole.end()..]
				.chars()
				.next()
				.is_some_and(|c| c.is_ascii_hexdigit())
			{
				continue;
			}
			let token = hex.as_str().to_ascii_lowercase();
			if candidates.contains(&token) {
				continue;
			}
			candidates.push(token);
			if candidates.len() >= MAX_TOKEN_CANDIDATES {
				return candidates;
			}
		}
	}
	candidates
}

/// Where sessions live (`RedisCache` under `tools:` in production).
pub trait SessionStore: Sync {
	fn load(&self, key: &str) -> impl Future<Output = Option<Session>> + Send;
	fn save(&self, key: &str, session: &Session) -> impl Future<Output = ()> + Send;
}

impl SessionStore for RedisCache {
	async fn load(&self, key: &str) -> Option<Session> {
		self.get::<Session>(key).await
	}

	async fn save(&self, key: &str, session: &Session) {
		self.set(key, session, Some(TEST_SESSION_TTL_SECONDS)).await;
	}
}

pub fn session_key(token: &str) -> String {
	format!("deliverability-test:{token}")
}

/// Writes the session under the raw token and under `test-<raw>`.
pub async fn store_session<S: SessionStore>(store: &S, raw_token: &str, session: &Session) {
	store.save(&session_key(raw_token), session).await;
	store.save(&session_key(&session.token), session).await;
}

/// `getDeliverabilityTestSession`.
pub async fn poll_session<S: SessionStore>(store: &S, token_param: &str) -> GetSessionResponse {
	let raw = normalize_token(token_param);
	let session = if is_pollable(&raw) {
		store.load(&session_key(&raw)).await
	} else {
		None
	};
	match session.filter(|s| tokens_match(&s.token, &format!("test-{raw}"))) {
		Some(session) => GetSessionResponse {
			token: session.token,
			address: session.address,
			status: session.status,
			created_at: session.created_at,
			expires_at: session.expires_at,
			report: session.report,
			error: session.error,
		},
		None => {
			let now = iso_now();
			GetSessionResponse {
				token: slice16(token_param, 80).to_string(),
				address: String::new(),
				status: SessionStatus::Expired,
				created_at: now.clone(),
				expires_at: now,
				report: None,
				error: Some(
					"Test session not found or has expired. Tests are automatically deleted after 24 hours."
						.into(),
				),
			}
		}
	}
}

async fn find_session<S: SessionStore>(store: &S, raw: &str) -> Option<(Session, String)> {
	for raw_token in token_candidates(raw) {
		if let Some(session) = store.load(&session_key(&raw_token)).await
			&& tokens_match(&session.token, &format!("test-{raw_token}"))
		{
			return Some((session, raw_token));
		}
	}
	None
}

/// `processInboundTesterEmail`: analyze `raw` for the session it names.
pub async fn process_inbound<S, D, Z, P>(
	store: &S,
	network: Network<'_, D, Z, P>,
	raw: String,
) -> IngestResult
where
	S: SessionStore,
	D: AnalyzerDns,
	Z: DnsblDns,
	P: Prober,
{
	if len16(&raw) > MAX_INTERNAL_INJECT_BYTES {
		return IngestResult::failed("Message too large to analyze");
	}
	let Some((session, raw_token)) = find_session(store, &raw).await else {
		// Recipient addresses are personal data: never logged or echoed.
		tracing::debug!("No active test session for message");
		return IngestResult::failed("No active test session for this message");
	};
	tracing::info!("Running analyzer suite for a test session");

	let Ok(_permit) = ANALYSES.acquire().await else {
		return IngestResult::failed("Could not process the message");
	};
	let prepared = match tokio::task::spawn_blocking(move || analyzer::prepare(&raw)).await {
		Ok(prepared) => prepared,
		Err(error) => {
			tracing::error!(error = %error, "Error processing inbound tester email");
			return IngestResult::failed("Could not process the message");
		}
	};

	let mut updated = session.clone();
	match prepared {
		Ok(prepared) => {
			let report = analyzer::analyze(prepared, network).await;
			let score = report.score;
			let verdict = report.verdict;
			let value = serde_json::to_value(&report).unwrap_or(Value::Null);
			updated.status = SessionStatus::Received;
			updated.report = Some(value);
			store_session(store, &raw_token, &updated).await;
			tracing::info!(score, verdict = ?verdict, "Completed deliverability test");
			IngestResult {
				success: true,
				token: Some(session.token),
				error: None,
			}
		}
		Err(error) => {
			updated.status = SessionStatus::Error;
			updated.error = Some(error.0.to_string());
			store_session(store, &raw_token, &updated).await;
			tracing::error!(error = error.0, "Error analyzing inbound tester email");
			IngestResult {
				success: false,
				token: Some(session.token),
				error: Some(error.0.to_string()),
			}
		}
	}
}

/// A message's dedupe key for the subscriber: its Message-ID
/// (`/Message-ID:\s*(<[^>]+>)/i`), else its first 300 characters.
pub fn dedupe_key(raw: &str) -> String {
	let lower = raw.to_ascii_lowercase();
	let mut from = 0;
	while let Some(found) = lower[from..].find("message-id:") {
		let start = from + found + "message-id:".len();
		let rest = raw[start..].trim_start_matches(is_ws);
		if let Some(body) = rest.strip_prefix('<')
			&& let Some(close) = body.find('>')
			&& close > 0
		{
			return trim(&rest[..close + 2]).to_string();
		}
		from = start;
	}
	slice16(raw, 300).to_string()
}

#[cfg(test)]
pub mod memory {
	//! An in-memory [`SessionStore`] for tests.

	use std::{collections::HashMap, sync::Mutex};

	use super::*;

	#[derive(Default)]
	pub struct MemoryStore(pub Mutex<HashMap<String, String>>);

	impl SessionStore for MemoryStore {
		async fn load(&self, key: &str) -> Option<Session> {
			let raw = self.0.lock().expect("lock").get(key).cloned()?;
			serde_json::from_str(&raw).ok()
		}

		async fn save(&self, key: &str, session: &Session) {
			let raw = serde_json::to_string(session).expect("serializable");
			self.0.lock().expect("lock").insert(key.to_string(), raw);
		}
	}
}
