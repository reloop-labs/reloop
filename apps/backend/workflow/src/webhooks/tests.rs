//! Webhook dispatch and delivery against the local stack (Postgres, Redis;
//! `bun` for the Node interop test). Each test creates its own
//! organizations and rows and deletes them afterwards, even on panic. When
//! Postgres or Redis is unreachable the tests print a note and pass.

use std::{
	collections::HashSet,
	future::Future,
	sync::{Arc, Mutex},
	time::Duration,
};

use futures_util::future::BoxFuture;
use reloop_service::{bus::Bus, cache::Redis, kumomta::KumoRecord};
use reloop_webhook_delivery::{
	http::PinnedClient,
	secret::{KeyState, SecretCodec},
	signer::verify_webhook_signature,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
	io::{AsyncReadExt, AsyncWriteExt},
	net::TcpListener,
};

use super::{
	Deps, Transport,
	delivery::{self, Outcome, WEBHOOK_SECRET_UNREADABLE_MESSAGE},
	dispatcher::{DispatchInput, dispatch},
	enqueue::{self, EnqueueOutcome},
	queue::DeliveryEnqueue,
	store, subscribers, sweeper,
};

/// Nothing listens here: publishes fail fast and never reach a running stack.
const DEAD_NATS: &str = "nats://127.0.0.1:1";

fn pg_url() -> String {
	std::env::var("PG_URL")
		.unwrap_or_else(|_| "postgresql://reloop:reloop123@localhost:5432/reloop".into())
}

fn redis_url() -> String {
	std::env::var("REDIS_URL").unwrap_or_else(|_| "redis://:reloop123@localhost:6379".into())
}

/// Records what would be queued; can be told to fail or to report jobs.
#[derive(Default)]
pub struct Recorder {
	pub calls: Mutex<Vec<(String, u32, u64)>>,
	pub fail: Mutex<bool>,
	pub existing: Mutex<HashSet<String>>,
}

impl Recorder {
	fn calls(&self) -> Vec<(String, u32, u64)> {
		self.calls.lock().unwrap().clone()
	}
}

impl DeliveryEnqueue for Recorder {
	fn enqueue(
		&self,
		delivery_id: &str,
		attempts: u32,
		delay_ms: u64,
	) -> BoxFuture<'_, anyhow::Result<()>> {
		let result = if *self.fail.lock().unwrap() {
			Err(anyhow::anyhow!("redis down"))
		} else {
			self.calls
				.lock()
				.unwrap()
				.push((delivery_id.to_string(), attempts, delay_ms));
			Ok(())
		};
		Box::pin(async move { result })
	}

	fn job_exists(&self, delivery_id: &str) -> BoxFuture<'_, anyhow::Result<bool>> {
		let result = if *self.fail.lock().unwrap() {
			Err(anyhow::anyhow!("redis down"))
		} else {
			Ok(self.existing.lock().unwrap().contains(delivery_id))
		};
		Box::pin(async move { result })
	}
}

pub const TEST_KEY: [u8; 32] = [7; 32];
pub const SECRET: &str = "whsec_rust_delivery_test";

pub struct Fx {
	pub deps: Deps,
	pub queue: Arc<Recorder>,
	pub org: String,
	pub other_org: String,
	pub user: String,
	pub codec: SecretCodec,
}

impl Fx {
	async fn create() -> Option<Self> {
		let db = reloop_service::db::connect_lazy(&pg_url()).ok()?;
		let redis = Redis::open(&redis_url()).ok()?;
		if redis.ping().await.is_err() || reloop_service::db::ping(&db).await.is_err() {
			eprintln!("skipping: local Postgres / Redis not reachable");
			return None;
		}
		let codec = SecretCodec::new(KeyState::Ok(TEST_KEY), false);
		let queue = Arc::new(Recorder::default());
		let s = cuid2::create_id();
		let fx = Self {
			deps: Deps {
				db,
				redis,
				bus: Bus::new(DEAD_NATS),
				queue: queue.clone(),
				secrets: Arc::new(codec.clone()),
				http: Transport::local(PinnedClient::shared(), Duration::from_secs(3)),
			},
			queue,
			org: format!("org_wfrs_{s}"),
			other_org: format!("org_wfrs_other_{s}"),
			user: format!("user_wfrs_{s}"),
			codec,
		};
		for org in [&fx.org, &fx.other_org] {
			sqlx::query("INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust workflow test', $1, now())")
				.bind(org)
				.execute(&fx.deps.db)
				.await
				.unwrap();
		}
		sqlx::query(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
		)
		.bind(&fx.user)
		.execute(&fx.deps.db)
		.await
		.unwrap();
		Some(fx)
	}

	async fn cleanup(&self) {
		let db = &self.deps.db;
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM webhook WHERE organization_id = $1",
				"DELETE FROM webhook_event WHERE organization_id = $1",
				"DELETE FROM email_log WHERE organization_id = $1",
				"DELETE FROM mailbox WHERE organization_id = $1",
				"DELETE FROM contact WHERE organization_id = $1",
				"DELETE FROM \"group\" WHERE organization_id = $1",
				"DELETE FROM domain_dns_record WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement).bind(org).execute(db).await;
			}
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(db)
			.await;
	}

	pub fn db(&self) -> &PgPool {
		&self.deps.db
	}

	/// A webhook of `org`, subscribed to `events`, with the encrypted test
	/// secret unless `stored_secret` is given.
	pub async fn webhook(
		&self,
		org: &str,
		url: &str,
		events: &[&str],
		extra: WebhookOpts,
	) -> String {
		let id = store::new_id("wh");
		let secret = extra
			.stored_secret
			.unwrap_or_else(|| self.codec.encrypt(SECRET).unwrap());
		sqlx::query(
			"INSERT INTO webhook (id, name, url, secret, organization_id, user_id, status, custom_headers, \
			 rate_limit_enabled, max_requests_per_minute, max_retries, filtering_options, consecutive_failures) \
			 VALUES ($1, 'test', $2, $3, $4, $5, $6::webhook_status, $7, $8, $9, $10, $11, $12)",
		)
		.bind(&id)
		.bind(url)
		.bind(secret)
		.bind(org)
		.bind(&self.user)
		.bind(extra.status.unwrap_or("active"))
		.bind(extra.custom_headers)
		.bind(extra.rate_limit_per_minute.is_some())
		.bind(extra.rate_limit_per_minute.unwrap_or(60))
		.bind(extra.max_retries.unwrap_or(7))
		.bind(extra.filtering)
		.bind(extra.consecutive_failures.unwrap_or(0))
		.execute(self.db())
		.await
		.unwrap();
		for event in events {
			sqlx::query(
				"INSERT INTO webhook_event_subscription (id, webhook_id, event_id, is_enabled) VALUES ($1, $2, $3, true)",
			)
			.bind(store::new_id("whsub"))
			.bind(&id)
			.bind(event)
			.execute(self.db())
			.await
			.unwrap();
		}
		id
	}

	/// A pending delivery of `webhook_id` with an event of `org`.
	pub async fn delivery(&self, org: &str, webhook_id: &str, source: &str) -> String {
		let event_id = store::new_id("whev");
		sqlx::query(
			"INSERT INTO webhook_event (id, event, payload, source, organization_id) VALUES ($1, 'email.sent', '{}', $2, $3)",
		)
		.bind(&event_id)
		.bind(source)
		.bind(org)
		.execute(self.db())
		.await
		.unwrap();
		let id = store::new_id("whde");
		sqlx::query(
			"INSERT INTO webhook_delivery (id, webhook_id, webhook_event_id, event_type, event_data, status, request_url, max_attempts) \
			 VALUES ($1, $2, $3, 'email.sent', $4, 'pending', 'https://x', 7)",
		)
		.bind(&id)
		.bind(webhook_id)
		.bind(&event_id)
		.bind(json!({"email_id": "em_1", "status": "sent"}))
		.execute(self.db())
		.await
		.unwrap();
		id
	}

	pub async fn delivery_row(&self, id: &str) -> Value {
		let row: (Value,) = sqlx::query_as(
			"SELECT json_build_object('status', status::text, 'attempt', attempt_number, 'error', error_message, \
			 'response_status', response_status, 'response_body', response_body, 'next_retry_at', next_retry_at, \
			 'completed_at', completed_at, 'request_headers', request_headers, 'request_body', request_body, \
			 'attempts', (SELECT json_agg(json_build_object('status', a.status::text, 'n', a.attempt_number, 'error', a.error_message) ORDER BY a.attempt_number) \
			   FROM webhook_delivery_attempt a WHERE a.webhook_delivery_id = d.id)) \
			 FROM webhook_delivery d WHERE id = $1",
		)
		.bind(id)
		.fetch_one(self.db())
		.await
		.unwrap();
		row.0
	}

	pub async fn webhook_row(&self, id: &str) -> Value {
		let row: (Value,) = sqlx::query_as(
			"SELECT json_build_object('status', status::text, 'success', success_count, 'failure', failure_count, \
			 'consecutive', consecutive_failures, 'last_triggered', last_triggered_at) FROM webhook WHERE id = $1",
		)
		.bind(id)
		.fetch_one(self.db())
		.await
		.unwrap();
		row.0
	}
}

#[derive(Default)]
pub struct WebhookOpts {
	pub stored_secret: Option<String>,
	pub status: Option<&'static str>,
	pub custom_headers: Option<Value>,
	pub rate_limit_per_minute: Option<i32>,
	pub max_retries: Option<i32>,
	pub filtering: Option<Value>,
	pub consecutive_failures: Option<i32>,
}

pub async fn with_fx<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fx>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fx) = Fx::create().await else {
		return;
	};
	let fx = Arc::new(fx);
	let outcome = tokio::spawn(test(fx.clone())).await;
	fx.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

/// A local HTTP server answering each connection with the next response
/// (the last one repeats; `None` = never answer). Returns its base URL and
/// the raw requests it received.
pub async fn server(
	responses: Vec<Option<(u16, &'static str)>>,
) -> (String, Arc<Mutex<Vec<String>>>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let port = listener.local_addr().unwrap().port();
	let seen = Arc::new(Mutex::new(Vec::new()));
	let log = seen.clone();
	tokio::spawn(async move {
		let mut index = 0;
		loop {
			let Ok((mut socket, _)) = listener.accept().await else {
				return;
			};
			let response = responses[index.min(responses.len() - 1)];
			index += 1;
			let log = log.clone();
			tokio::spawn(async move {
				let request = read_request(&mut socket).await;
				log.lock().unwrap().push(request);
				let Some((status, body)) = response else {
					tokio::time::sleep(Duration::from_secs(60)).await;
					return;
				};
				let reply = format!(
					"HTTP/1.1 {status} X\r\nContent-Length: {}\r\nX-Reply: yes\r\nConnection: close\r\n\r\n{body}",
					body.len()
				);
				let _ = socket.write_all(reply.as_bytes()).await;
				let _ = socket.shutdown().await;
			});
		}
	});
	(format!("http://127.0.0.1:{port}/hook"), seen)
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
	let mut request = Vec::new();
	let mut buf = [0u8; 8192];
	while let Ok(n) = socket.read(&mut buf).await {
		if n == 0 {
			break;
		}
		request.extend_from_slice(&buf[..n]);
		let text = String::from_utf8_lossy(&request).to_string();
		if let Some(end) = text.find("\r\n\r\n") {
			let length = text
				.lines()
				.find_map(|l| {
					l.to_ascii_lowercase()
						.strip_prefix("content-length: ")
						.map(|v| v.trim().parse::<usize>().unwrap_or(0))
				})
				.unwrap_or(0);
			if request.len() >= end + 4 + length {
				break;
			}
		}
	}
	String::from_utf8_lossy(&request).to_string()
}

fn header<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
	raw.lines().find_map(|line| {
		let (n, v) = line.split_once(": ")?;
		n.eq_ignore_ascii_case(name).then_some(v)
	})
}

fn body(raw: &str) -> &str {
	raw.split_once("\r\n\r\n").map_or("", |(_, b)| b)
}

// ── Delivery worker ──────────────────────────────────────────────────────

#[tokio::test]
async fn delivers_a_signed_request_and_records_success() {
	with_fx(|fx| async move {
		let (url, seen) = server(vec![Some((200, "thanks"))]).await;
		let hook = fx
			.webhook(
				&fx.org,
				&url,
				&[],
				WebhookOpts {
					custom_headers: Some(
						json!({"X-Tenant": "t1", "Reloop-Signature": "forged", "Content-Type": "text/plain"}),
					),
					consecutive_failures: Some(4),
					..Default::default()
				},
			)
			.await;
		let id = fx.delivery(&fx.org, &hook, "email").await;
		let outcome = delivery::process(&fx.deps, &id, 1, false).await.unwrap();
		assert_eq!(outcome, Outcome::Delivered { status: 200 });

		let raw = seen.lock().unwrap()[0].clone();
		let sent = body(&raw);
		let signature = header(&raw, "Reloop-Signature").unwrap();
		let ts: i64 = header(&raw, "Reloop-Timestamp").unwrap().parse().unwrap();
		assert!(verify_webhook_signature(SECRET, sent, signature, 300, ts));
		assert_eq!(header(&raw, "Content-Type"), Some("application/json"));
		assert_eq!(header(&raw, "User-Agent"), Some("Reloop-Webhooks/1.0"));
		assert_eq!(header(&raw, "X-Tenant"), Some("t1"));
		let envelope: Value = serde_json::from_str(sent).unwrap();
		assert_eq!(envelope["type"], "email.sent");
		assert_eq!(
			envelope["data"],
			json!({"email_id": "em_1", "status": "sent"})
		);
		assert!(envelope.get("source").is_none());
		assert_eq!(header(&raw, "Reloop-Id"), envelope["id"].as_str());

		let row = fx.delivery_row(&id).await;
		assert_eq!(row["status"], "success");
		assert_eq!(row["attempt"], 1);
		assert_eq!(row["response_status"], 200);
		assert_eq!(row["response_body"], "thanks");
		assert!(row["error"].is_null() && row["next_retry_at"].is_null());
		assert!(!row["completed_at"].is_null());
		assert_eq!(row["request_headers"]["X-Tenant"], "t1");
		assert_eq!(row["request_body"], envelope);
		assert_eq!(
			row["attempts"],
			json!([{"status": "success", "n": 1, "error": null}])
		);
		let hook_row = fx.webhook_row(&hook).await;
		assert_eq!(
			(
				hook_row["success"].as_i64(),
				hook_row["consecutive"].as_i64()
			),
			(Some(1), Some(0))
		);

		// A second (duplicate or stalled) job for a finished delivery sends nothing.
		let again = delivery::process(&fx.deps, &id, 2, false).await.unwrap();
		assert_eq!(again, Outcome::AlreadyFinished);
		assert_eq!(seen.lock().unwrap().len(), 1);
	})
	.await;
}

#[tokio::test]
async fn manual_events_are_marked_in_the_signed_body() {
	with_fx(|fx| async move {
		let (url, seen) = server(vec![Some((204, ""))]).await;
		let hook = fx.webhook(&fx.org, &url, &[], WebhookOpts::default()).await;
		let id = fx.delivery(&fx.org, &hook, "manual").await;
		delivery::process(&fx.deps, &id, 1, true).await.unwrap();
		let raw = seen.lock().unwrap()[0].clone();
		let envelope: Value = serde_json::from_str(body(&raw)).unwrap();
		assert_eq!(envelope["source"], "manual");
	})
	.await;
}

#[tokio::test]
async fn http_errors_retry_until_the_last_attempt() {
	with_fx(|fx| async move {
		let (url, _seen) = server(vec![Some((404, "nope"))]).await;
		let hook = fx.webhook(&fx.org, &url, &[], WebhookOpts::default()).await;
		let id = fx.delivery(&fx.org, &hook, "email").await;

		let error = delivery::process(&fx.deps, &id, 1, false).await.unwrap_err();
		assert!(matches!(&error, delivery::DeliveryError::Retry { why } if why == "Webhook endpoint returned HTTP 404: nope"));
		let row = fx.delivery_row(&id).await;
		assert_eq!(row["status"], "retrying");
		assert_eq!(row["error"], "HTTP 404: nope");
		assert!(row["completed_at"].is_null());
		// next_retry_at is about 5 s out (webhook-retry, attempt 1).
		let next: chrono::NaiveDateTime = serde_json::from_value(row["next_retry_at"].clone()).unwrap();
		let gap = (next - store::now_ms()).num_milliseconds();
		assert!((3_000..=5_100).contains(&gap), "{gap}");
		let hook_row = fx.webhook_row(&hook).await;
		assert_eq!(hook_row["failure"], 0, "intermediate failures are not counted");
		assert!(!hook_row["last_triggered"].is_null());

		// The last attempt (5xx) is final and counted.
		let (url, _seen) = server(vec![Some((503, "down"))]).await;
		sqlx::query("UPDATE webhook SET url = $2 WHERE id = $1")
			.bind(&hook)
			.bind(&url)
			.execute(fx.db())
			.await
			.unwrap();
		let outcome = delivery::process(&fx.deps, &id, 2, true).await.unwrap();
		assert_eq!(outcome, Outcome::Failed { disabled_endpoint: false });
		let row = fx.delivery_row(&id).await;
		assert_eq!(row["status"], "failed");
		assert_eq!(row["attempt"], 2);
		assert!(row["next_retry_at"].is_null() && !row["completed_at"].is_null());
		assert_eq!(
			row["attempts"],
			json!([
				{"status": "failed", "n": 1, "error": "HTTP 404: nope"},
				{"status": "failed", "n": 2, "error": "HTTP 503: down"}
			])
		);
		let hook_row = fx.webhook_row(&hook).await;
		assert_eq!((hook_row["failure"].as_i64(), hook_row["consecutive"].as_i64()), (Some(1), Some(1)));
	})
	.await;
}

#[tokio::test]
async fn a_timeout_is_retried_with_a_summary_message() {
	with_fx(|fx| async move {
		let (url, _seen) = server(vec![None]).await;
		let hook = fx.webhook(&fx.org, &url, &[], WebhookOpts::default()).await;
		let id = fx.delivery(&fx.org, &hook, "email").await;
		let mut deps = fx.deps.clone();
		deps.http = Transport::local(PinnedClient::shared(), Duration::from_millis(300));
		let error = delivery::process(&deps, &id, 1, false).await.unwrap_err();
		assert!(matches!(error, delivery::DeliveryError::Retry { .. }));
		let row = fx.delivery_row(&id).await;
		assert_eq!(row["status"], "retrying");
		assert_eq!(row["error"], "The endpoint did not respond in time");
	})
	.await;
}

#[tokio::test]
async fn ssrf_refusals_are_final_and_never_leak_addresses() {
	with_fx(|fx| async move {
		// Production transport: loopback, metadata and odd ports are refused
		// before connecting.
		let mut deps = fx.deps.clone();
		deps.http = Transport::pinned(PinnedClient::shared());
		for url in [
			"https://127.0.0.1/hook",
			"https://169.254.169.254/latest/meta-data",
			"https://[::ffff:a9fe:a9fe]/",
			"https://example.com:6379/",
			"http://example.com/",
		] {
			let hook = fx.webhook(&fx.org, url, &[], WebhookOpts::default()).await;
			let id = fx.delivery(&fx.org, &hook, "email").await;
			// Not the last attempt, yet final: SSRF is never retried.
			let outcome = delivery::process(&deps, &id, 1, false).await.unwrap();
			assert_eq!(
				outcome,
				Outcome::Failed {
					disabled_endpoint: false
				},
				"{url}"
			);
			let row = fx.delivery_row(&id).await;
			assert_eq!(row["status"], "failed", "{url}");
			let error = row["error"].as_str().unwrap();
			assert!(
				!error.contains("169.254") && !error.contains("127.0.0.1"),
				"{error}"
			);
			assert_eq!(fx.webhook_row(&hook).await["failure"], 1, "{url}");
		}
	})
	.await;
}

#[tokio::test]
async fn an_undecryptable_secret_fails_once_without_counting() {
	with_fx(|fx| async move {
		let (url, seen) = server(vec![Some((200, ""))]).await;
		for stored in [
			// Tampered ciphertext, and a value encrypted under another key.
			"enc:000000000000000000000000:00000000000000000000000000000000:00".to_string(),
			SecretCodec::new(KeyState::Ok([9; 32]), false)
				.encrypt(SECRET)
				.unwrap(),
		] {
			let hook = fx
				.webhook(
					&fx.org,
					&url,
					&[],
					WebhookOpts {
						stored_secret: Some(stored),
						..Default::default()
					},
				)
				.await;
			let id = fx.delivery(&fx.org, &hook, "email").await;
			let outcome = delivery::process(&fx.deps, &id, 1, false).await.unwrap();
			assert_eq!(outcome, Outcome::SecretUnreadable);
			let row = fx.delivery_row(&id).await;
			assert_eq!(row["status"], "failed");
			assert_eq!(row["error"], WEBHOOK_SECRET_UNREADABLE_MESSAGE);
			assert_eq!(
				row["attempts"],
				json!([{"status": "failed", "n": 1, "error": WEBHOOK_SECRET_UNREADABLE_MESSAGE}])
			);
			let hook_row = fx.webhook_row(&hook).await;
			assert_eq!(
				(hook_row["failure"].as_i64(), hook_row["status"].as_str()),
				(Some(0), Some("active"))
			);
		}
		assert!(seen.lock().unwrap().is_empty(), "nothing is sent unsigned");
	})
	.await;
}

#[tokio::test]
async fn the_tenth_consecutive_terminal_failure_disables_the_endpoint() {
	with_fx(|fx| async move {
		let (url, _seen) = server(vec![Some((500, "x"))]).await;
		let hook = fx
			.webhook(
				&fx.org,
				&url,
				&[],
				WebhookOpts {
					consecutive_failures: Some(8),
					..Default::default()
				},
			)
			.await;
		let first = fx.delivery(&fx.org, &hook, "email").await;
		assert_eq!(
			delivery::process(&fx.deps, &first, 7, true).await.unwrap(),
			Outcome::Failed {
				disabled_endpoint: false
			}
		);
		assert_eq!(fx.webhook_row(&hook).await["status"], "active");
		let second = fx.delivery(&fx.org, &hook, "email").await;
		assert_eq!(
			delivery::process(&fx.deps, &second, 7, true).await.unwrap(),
			Outcome::Failed {
				disabled_endpoint: true
			}
		);
		let hook_row = fx.webhook_row(&hook).await;
		assert_eq!(
			(
				hook_row["status"].as_str(),
				hook_row["consecutive"].as_i64()
			),
			(Some("failed"), Some(10))
		);
		// Further deliveries to the disabled endpoint fail without sending.
		let third = fx.delivery(&fx.org, &hook, "email").await;
		assert_eq!(
			delivery::process(&fx.deps, &third, 1, false).await.unwrap(),
			Outcome::EndpointUnavailable
		);
		assert_eq!(fx.delivery_row(&third).await["error"], "Webhook is failed");

		// A success resets the streak; a paused endpoint is never flipped.
		let paused = fx
			.webhook(
				&fx.org,
				&url,
				&[],
				WebhookOpts {
					consecutive_failures: Some(20),
					status: Some("paused"),
					..Default::default()
				},
			)
			.await;
		let outcome = store::record_terminal_outcome(fx.db(), &paused, false)
			.await
			.unwrap()
			.unwrap();
		assert!(!outcome.disabled);
		assert_eq!(fx.webhook_row(&paused).await["status"], "paused");
		store::record_terminal_outcome(fx.db(), &paused, true)
			.await
			.unwrap();
		assert_eq!(fx.webhook_row(&paused).await["consecutive"], 0);
	})
	.await;
}

#[tokio::test]
async fn deleted_endpoints_and_unknown_deliveries() {
	with_fx(|fx| async move {
		let (url, seen) = server(vec![Some((200, ""))]).await;
		let hook = fx.webhook(&fx.org, &url, &[], WebhookOpts::default()).await;
		let id = fx.delivery(&fx.org, &hook, "email").await;
		sqlx::query("UPDATE webhook SET deleted_at = now() WHERE id = $1")
			.bind(&hook)
			.execute(fx.db())
			.await
			.unwrap();
		assert_eq!(
			delivery::process(&fx.deps, &id, 1, false).await.unwrap(),
			Outcome::EndpointUnavailable
		);
		assert_eq!(
			fx.delivery_row(&id).await["error"],
			"Webhook endpoint was deleted"
		);
		assert_eq!(
			delivery::process(&fx.deps, "whde_doesnotexist", 1, false)
				.await
				.unwrap(),
			Outcome::NotFound
		);
		assert!(seen.lock().unwrap().is_empty());
	})
	.await;
}

// ── Dispatcher ───────────────────────────────────────────────────────────

fn email_input(org: &str, key: Option<&str>) -> DispatchInput {
	DispatchInput {
		event_type: "email.delivered".into(),
		data: serde_json::from_value(
			json!({"email_id": "em_1", "to": ["a@b.c"], "status": "delivered", "secret_field": 1}),
		)
		.unwrap(),
		organization_id: org.to_string(),
		source: "kumomta",
		idempotency_key: key.map(str::to_string),
		user_id: None,
	}
}

#[tokio::test]
async fn dispatch_applies_subscriptions_filters_and_isolation() {
	with_fx(|fx| async move {
		let url = "https://hooks.example.test/x";
		let plain = fx.webhook(&fx.org, url, &["email.delivered"], WebhookOpts { max_retries: Some(3), ..Default::default() }).await;
		let filtered = fx
			.webhook(
				&fx.org,
				url,
				&["email.delivered"],
				WebhookOpts {
					filtering: Some(json!({"excludeFields": ["secret_field"], "matchConditions": {"status": "delivered"}})),
					..Default::default()
				},
			)
			.await;
		let _no_match = fx
			.webhook(&fx.org, url, &["email.delivered"], WebhookOpts { filtering: Some(json!({"matchConditions": {"status": "bounced"}})), ..Default::default() })
			.await;
		let _malformed = fx
			.webhook(&fx.org, url, &["email.delivered"], WebhookOpts { filtering: Some(json!({"excludeFields": "secret_field"})), ..Default::default() })
			.await;
		let _paused = fx.webhook(&fx.org, url, &["email.delivered"], WebhookOpts { status: Some("paused"), ..Default::default() }).await;
		let _other_event = fx.webhook(&fx.org, url, &["email.bounced"], WebhookOpts::default()).await;
		let other_org = fx.webhook(&fx.other_org, url, &["email.delivered"], WebhookOpts::default()).await;

		let outcome = dispatch(&fx.deps, email_input(&fx.org, Some(&format!("{}:k1", fx.org)))).await;
		assert_eq!(outcome.delivery_count, 2);
		let calls = fx.queue.calls();
		assert_eq!(calls.len(), 2);
		let rows: Vec<(String, String, Value, i32, String)> = sqlx::query_as(
			"SELECT id, webhook_id, event_data, max_attempts, status::text FROM webhook_delivery WHERE webhook_event_id = $1 ORDER BY webhook_id",
		)
		.bind(outcome.event_id.as_deref().unwrap())
		.fetch_all(fx.db())
		.await
		.unwrap();
		assert_eq!(rows.len(), 2);
		for (id, webhook_id, data, max_attempts, status) in &rows {
			assert_eq!(status, "pending");
			let call = calls.iter().find(|c| &c.0 == id).expect("queued");
			assert_eq!(call.1 as i32, *max_attempts);
			assert_eq!(call.2, 0);
			if webhook_id == &plain {
				assert_eq!(*max_attempts, 3);
				assert_eq!(data["secret_field"], 1);
			} else {
				assert_eq!(webhook_id, &filtered);
				assert!(data.get("secret_field").is_none());
			}
			assert_ne!(webhook_id, &other_org);
		}

		// The same idempotency key dispatches nothing more.
		let again = dispatch(&fx.deps, email_input(&fx.org, Some(&format!("{}:k1", fx.org)))).await;
		assert_eq!((again.event_id, again.delivery_count), (outcome.event_id.clone(), 0));
		assert_eq!(fx.queue.calls().len(), 2);

		// A failed enqueue leaves the row pending for the sweeper.
		*fx.queue.fail.lock().unwrap() = true;
		let failed = dispatch(&fx.deps, email_input(&fx.org, None)).await;
		assert_eq!(failed.delivery_count, 0);
		let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM webhook_delivery WHERE webhook_event_id = $1 AND status = 'pending'")
			.bind(failed.event_id.as_deref().unwrap())
			.fetch_one(fx.db())
			.await
			.unwrap();
		assert_eq!(pending, 2);
	})
	.await;
}

#[tokio::test]
async fn dispatch_holds_deliveries_over_the_rate_limit() {
	with_fx(|fx| async move {
		let hook = fx
			.webhook(
				&fx.org,
				"https://hooks.example.test/x",
				&["email.delivered"],
				WebhookOpts {
					rate_limit_per_minute: Some(1),
					..Default::default()
				},
			)
			.await;
		// Both dispatches must land in one minute window.
		let into_minute = chrono::Utc::now().timestamp_millis() % 60_000;
		if into_minute > 57_000 {
			tokio::time::sleep(Duration::from_millis((60_500 - into_minute) as u64)).await;
		}
		dispatch(&fx.deps, email_input(&fx.org, None)).await;
		dispatch(&fx.deps, email_input(&fx.org, None)).await;
		let calls = fx.queue.calls();
		assert_eq!(calls.len(), 2);
		assert_eq!(calls[0].2, 0);
		assert!(
			calls[1].2 >= 1_000 && calls[1].2 <= 65_000,
			"{:?}",
			calls[1]
		);
		let held: Option<chrono::NaiveDateTime> =
			sqlx::query_scalar("SELECT next_retry_at FROM webhook_delivery WHERE id = $1")
				.bind(&calls[1].0)
				.fetch_one(fx.db())
				.await
				.unwrap();
		assert!(held.is_some());
		let bucket = chrono::Utc::now().timestamp_millis() / 60_000;
		for b in [bucket - 1, bucket] {
			let _ = fx
				.deps
				.redis
				.expire(&format!("reloop:webhook-out:{hook}:{b}"), 1)
				.await;
		}
	})
	.await;
}

// ── Subscribers: identity comes from the database ────────────────────────

async fn insert_domain(fx: &Fx, org: &str) -> String {
	let id = store::new_id("dom");
	sqlx::query("INSERT INTO domain (id, domain, organization_id, user_id, status) VALUES ($1, $2, $3, $4, 'active')")
		.bind(&id)
		.bind(format!("{id}.example.test"))
		.bind(org)
		.bind(&fx.user)
		.execute(fx.db())
		.await
		.unwrap();
	id
}

async fn insert_email(fx: &Fx, org: &str, domain: &str) -> String {
	let id = store::new_id("em");
	sqlx::query(
		"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject, status, provider_message_id) \
		 VALUES ($1, $1, $2, $3, 'a@example.test', '[\"b@example.test\"]', 'Hello', 'sent', $1)",
	)
	.bind(&id)
	.bind(org)
	.bind(domain)
	.execute(fx.db())
	.await
	.unwrap();
	id
}

async fn events_of(fx: &Fx, org: &str) -> Vec<(String, Value)> {
	sqlx::query_as(
		"SELECT event, payload FROM webhook_event WHERE organization_id = $1 ORDER BY created_at",
	)
	.bind(org)
	.fetch_all(fx.db())
	.await
	.unwrap()
}

#[tokio::test]
async fn bus_events_only_dispatch_to_the_owning_organization() {
	with_fx(|fx| async move {
		let domain = insert_domain(&fx, &fx.org).await;
		let email = insert_email(&fx, &fx.org, &domain).await;
		let event = |org: &str, log: &str| subscribers::EmailEvent {
			organization_id: org.into(),
			email_log_id: log.into(),
			email_event_id: Some("ev_1".into()),
			scheduled_at: None,
			url: Some("https://clicked".into()),
			error_message: None,
		};

		// Another organization naming our email gets nothing.
		subscribers::on_email_event(&fx.deps, "email.sent", event(&fx.other_org, &email)).await.unwrap();
		assert!(events_of(&fx, &fx.other_org).await.is_empty());
		assert!(events_of(&fx, &fx.org).await.is_empty());

		subscribers::on_email_event(&fx.deps, "email.clicked", event(&fx.org, &email)).await.unwrap();
		let events = events_of(&fx, &fx.org).await;
		assert_eq!(events.len(), 1);
		assert_eq!(events[0].0, "email.clicked");
		assert_eq!(
			// jsonb: compared as values (Postgres reorders keys, for TS too).
			events[0].1,
			json!({"email_id": email, "from": "a@example.test", "to": ["b@example.test"], "subject": "Hello", "status": "sent", "url": "https://clicked"})
		);

		// Domain events: wrong org dropped.
		let domain_event = |org: &str| subscribers::DomainEvent {
			domain_id: domain.clone(),
			organization_id: org.into(),
		};
		subscribers::on_domain_event(&fx.deps, "domain.verify", domain_event(&fx.other_org)).await.unwrap();
		assert!(events_of(&fx, &fx.other_org).await.is_empty());
		subscribers::on_domain_event(&fx.deps, "domain.verify", domain_event(&fx.org)).await.unwrap();
		assert_eq!(events_of(&fx, &fx.org).await.len(), 2);

		// Contacts: wrong org dropped; a gone row only for the delete event.
		let contact = |org: &str, id: &str| subscribers::ContactLifecycle {
			organization_id: org.into(),
			contact_id: id.into(),
			email: "c@example.test".into(),
			first_name: None,
			last_name: None,
			status: "subscribed".into(),
		};
		subscribers::on_contact_lifecycle(&fx.deps, "contact.update", false, contact(&fx.org, "con_gone")).await.unwrap();
		assert_eq!(events_of(&fx, &fx.org).await.len(), 2);
		subscribers::on_contact_lifecycle(&fx.deps, "contact.delete", true, contact(&fx.org, "con_gone")).await.unwrap();
		assert_eq!(events_of(&fx, &fx.org).await.len(), 3);

		// Kumo: organization from the row; contradicting X-Org-ID dropped.
		let record = |org_claim: &str| {
			KumoRecord(json!({
				"type": "Bounce", "id": "kumo-1",
				"headers": {"X-Email-Log-ID": email, "X-Org-ID": org_claim},
				"response": {"code": 550, "content": "user unknown"},
			}))
		};
		subscribers::on_kumo_event(&fx.deps, record(&fx.other_org)).await.unwrap();
		assert!(events_of(&fx, &fx.other_org).await.is_empty());
		assert_eq!(events_of(&fx, &fx.org).await.len(), 3);
		subscribers::on_kumo_event(&fx.deps, record(&fx.org)).await.unwrap();
		let events = events_of(&fx, &fx.org).await;
		assert_eq!(events.len(), 4);
		assert_eq!(events[3].0, "email.bounced");
		assert_eq!(events[3].1["status"], "bounced");
		assert_eq!(events[3].1["error"], json!({"code": 550, "message": "user unknown"}));

		// Inbound mail: the mailbox must belong to the organization.
		let inbound: crate::webhooks::events::InboundEmailReceived = serde_json::from_value(json!({
			"inboundEmailId": "ie_1", "mailboxId": "mb_missing", "organizationId": fx.org,
			"fromEmail": "x@y.z", "toEmails": [], "subject": "s",
		}))
		.unwrap();
		subscribers::on_inbound_email(&fx.deps, inbound).await.unwrap();
		assert_eq!(events_of(&fx, &fx.org).await.len(), 4);
	})
	.await;
}

// ── Enqueue requests and the sweeper ─────────────────────────────────────

#[tokio::test]
async fn enqueue_requests_queue_only_new_pending_rows() {
	with_fx(|fx| async move {
		let hook = fx
			.webhook(
				&fx.org,
				"https://hooks.example.test/x",
				&[],
				WebhookOpts::default(),
			)
			.await;
		let id = fx.delivery(&fx.org, &hook, "manual").await;
		sqlx::query(
			"UPDATE webhook_delivery SET max_attempts = 3, next_retry_at = $2 WHERE id = $1",
		)
		.bind(&id)
		.bind(store::now_ms() + chrono::Duration::seconds(20))
		.execute(fx.db())
		.await
		.unwrap();
		let now = store::now_ms();
		let request = |attempts: i64| json!({"deliveryId": id, "attempts": attempts});
		assert_eq!(
			enqueue::handle(&fx.deps, &request(7), now).await.unwrap(),
			EnqueueOutcome::Queued
		);
		let calls = fx.queue.calls();
		assert_eq!(
			(calls[0].1, calls[0].2 >= 19_000 && calls[0].2 <= 20_000),
			(3, true)
		);
		assert_eq!(
			enqueue::handle(&fx.deps, &request(1), now).await.unwrap(),
			EnqueueOutcome::Queued
		);
		assert_eq!(
			fx.queue.calls()[1].1,
			1,
			"the message can only lower attempts"
		);

		assert_eq!(
			enqueue::handle(&fx.deps, &json!({"deliveryId": "x"}), now)
				.await
				.unwrap(),
			EnqueueOutcome::InvalidPayload
		);
		assert_eq!(
			enqueue::handle(
				&fx.deps,
				&json!({"deliveryId": "whde_unknown", "attempts": 3}),
				now
			)
			.await
			.unwrap(),
			EnqueueOutcome::NotFound
		);
		sqlx::query("UPDATE webhook_delivery SET attempt_number = 1 WHERE id = $1")
			.bind(&id)
			.execute(fx.db())
			.await
			.unwrap();
		assert_eq!(
			enqueue::handle(&fx.deps, &request(3), now).await.unwrap(),
			EnqueueOutcome::NotEnqueueable
		);

		let fresh = fx.delivery(&fx.org, &hook, "manual").await;
		*fx.queue.fail.lock().unwrap() = true;
		assert_eq!(
			enqueue::handle(&fx.deps, &json!({"deliveryId": fresh, "attempts": 3}), now)
				.await
				.unwrap(),
			EnqueueOutcome::EnqueueFailed
		);
		*fx.queue.fail.lock().unwrap() = false;
		sqlx::query("UPDATE webhook SET deleted_at = now() WHERE id = $1")
			.bind(&hook)
			.execute(fx.db())
			.await
			.unwrap();
		assert_eq!(
			enqueue::handle(&fx.deps, &json!({"deliveryId": fresh, "attempts": 3}), now)
				.await
				.unwrap(),
			EnqueueOutcome::NotEnqueueable
		);
	})
	.await;
}

#[tokio::test]
async fn the_sweeper_queues_only_lost_due_never_attempted_rows() {
	with_fx(|fx| async move {
		let hook = fx.webhook(&fx.org, "https://hooks.example.test/x", &[], WebhookOpts::default()).await;
		let other = fx.webhook(&fx.org, "https://hooks.example.test/y", &[], WebhookOpts::default()).await;
		let now = store::now_ms();
		let make = |webhook: String, age_minutes: i64, attempt: i32, status: &'static str, hold_seconds: Option<i64>| {
			let fx = fx.clone();
			async move {
				let id = fx.delivery(&fx.org, &webhook, "email").await;
				sqlx::query(
					"UPDATE webhook_delivery SET created_at = $2, attempt_number = $3, status = $4::webhook_delivery_status, \
					 next_retry_at = $5, max_attempts = 4 WHERE id = $1",
				)
				.bind(&id)
				.bind(now - chrono::Duration::minutes(age_minutes))
				.bind(attempt)
				.bind(status)
				.bind(hold_seconds.map(|s| now + chrono::Duration::seconds(s)))
				.execute(fx.db())
				.await
				.unwrap();
				id
			}
		};
		let lost = make(hook.clone(), 5, 0, "pending", None).await;
		let has_job = make(hook.clone(), 6, 0, "pending", None).await;
		let _too_young = make(hook.clone(), 1, 0, "pending", None).await;
		let _too_old = make(hook.clone(), 25 * 60, 0, "pending", None).await;
		let _attempted = make(hook.clone(), 5, 1, "retrying", None).await;
		let _held = make(hook.clone(), 5, 0, "pending", Some(60)).await;
		let _deleted = make(other.clone(), 5, 0, "pending", None).await;
		sqlx::query("UPDATE webhook SET deleted_at = now() WHERE id = $1").bind(&other).execute(fx.db()).await.unwrap();
		fx.queue.existing.lock().unwrap().insert(has_job.clone());

		let result = sweeper::sweep_once(&fx.deps, now, None, Some(&fx.org)).await.unwrap();
		assert_eq!((result.checked, result.queued, result.cursor), (2, 1, None));
		assert_eq!(fx.queue.calls(), [(lost.clone(), 4, 0)]);

		// The first failure stops the pass.
		*fx.queue.fail.lock().unwrap() = true;
		let result = sweeper::sweep_once(&fx.deps, now, None, Some(&fx.org)).await.unwrap();
		assert_eq!(result.queued, 0);
	})
	.await;
}

// ── BullMQ: one queue shared by the Node and Rust workers ────────────────

mod bullmq {
	use std::process::Command;

	use reloop_service::jobs::{self, Job, RedisConnection, WorkerConfig};

	use super::*;
	use crate::webhooks::{
		queue::{BullDeliveryQueue, DeliveryJobData},
		run_delivery_job, worker_config,
	};

	fn script() -> String {
		format!(
			"{}/src/webhooks/testdata/bullmq-node.ts",
			env!("CARGO_MANIFEST_DIR")
		)
	}

	fn bun(args: &[&str]) -> Option<Vec<Value>> {
		let output = Command::new("bun").arg(script()).args(args).output().ok()?;
		assert!(
			output.status.success(),
			"bun {args:?}: {}",
			String::from_utf8_lossy(&output.stderr)
		);
		Some(
			String::from_utf8_lossy(&output.stdout)
				.lines()
				.filter_map(|l| serde_json::from_str(l).ok())
				.collect(),
		)
	}

	async fn cleanup(prefix: &str) {
		let client = redis::Client::open(redis_url()).unwrap();
		let mut conn = client.get_multiplexed_async_connection().await.unwrap();
		let keys: Vec<String> = redis::cmd("KEYS")
			.arg(format!("{prefix}:*"))
			.query_async(&mut conn)
			.await
			.unwrap_or_default();
		if !keys.is_empty() {
			let _: Result<(), _> = redis::cmd("DEL").arg(keys).query_async(&mut conn).await;
		}
	}

	fn test_config(prefix: &str) -> WorkerConfig {
		WorkerConfig {
			prefix: prefix.to_string(),
			stop_on_shutdown_signal: false,
			shutdown_grace: Duration::from_secs(5),
			..worker_config()
		}
	}

	/// Node adds a `deliver-webhook` job exactly as the TS dispatcher does;
	/// the Rust worker runs it, failing once and retrying on `webhook-retry`
	/// (5 s); then Rust adds one and the Node worker (TS settings) reads it.
	#[tokio::test]
	async fn node_and_rust_share_one_deliver_webhook_job() {
		if Command::new("bun").arg("--version").output().is_err() {
			eprintln!("skipping: bun not installed");
			return;
		}
		with_fx(|fx| async move {
			let prefix = format!("wfrsbull{}", cuid2::create_id());
			let outcome = tokio::spawn({
				let fx = fx.clone();
				let prefix = prefix.clone();
				async move {
					let (url, seen) = server(vec![Some((500, "busy")), Some((200, "ok"))]).await;
					let hook = fx.webhook(&fx.org, &url, &[], WebhookOpts::default()).await;
					let id = fx.delivery(&fx.org, &hook, "email").await;
					bun(&["produce", &redis_url(), &prefix, &id, "3"]).unwrap();

					let conn = RedisConnection::new(redis_url());
					let deps = fx.deps.clone();
					let worker = jobs::spawn_worker(&conn, "webhook-delivery-queue", test_config(&prefix), move |job: Job, data: DeliveryJobData, _| {
						let deps = deps.clone();
						async move {
							assert_eq!(job.name(), "deliver-webhook");
							assert_eq!(job.opts().attempts, Some(3));
							run_delivery_job(&deps, &data.delivery_id, job.attempts_made(), job.opts().attempts).await
						}
					})
					.await
					.unwrap();
					let mut done = false;
					for _ in 0..200 {
						if fx.delivery_row(&id).await["status"] == "success" {
							done = true;
							break;
						}
						tokio::time::sleep(Duration::from_millis(100)).await;
					}
					worker.shutdown().await;
					assert!(done, "delivery not completed: {}", fx.delivery_row(&id).await);
					let row = fx.delivery_row(&id).await;
					assert_eq!(row["attempt"], 2);
					assert_eq!(seen.lock().unwrap().len(), 2);
					let times: Vec<chrono::NaiveDateTime> = sqlx::query_scalar(
						"SELECT created_at FROM webhook_delivery_attempt WHERE webhook_delivery_id = $1 ORDER BY attempt_number",
					)
					.bind(&id)
					.fetch_all(fx.db())
					.await
					.unwrap();
					let gap = (times[1] - times[0]).num_milliseconds();
					assert!(gap >= 4_500, "retried after {gap} ms, expected the 5 s webhook-retry delay");

					// Rust produces, Node consumes with the TS worker settings.
					let rust_queue = BullDeliveryQueue::with_prefix(conn.clone(), &prefix);
					rust_queue.enqueue("whde_rustmade", 5, 0).await.unwrap();
					assert!(rust_queue.job_exists("whde_rustmade").await.unwrap());
					// A second add with the same id is a no-op.
					rust_queue.enqueue("whde_rustmade", 5, 0).await.unwrap();
					let seen_by_node = bun(&["consume", &redis_url(), &prefix, "15"]).unwrap();
					assert_eq!(seen_by_node.len(), 1, "{seen_by_node:?}");
					let job = &seen_by_node[0];
					assert_eq!(job["id"], "whde_rustmade");
					assert_eq!(job["name"], "deliver-webhook");
					assert_eq!(job["data"], json!({"deliveryId": "whde_rustmade"}));
					assert_eq!(job["opts"]["attempts"], 5);
					assert_eq!(job["opts"]["backoff"]["type"], "webhook-retry");
				}
			})
			.await;
			cleanup(&prefix).await;
			if let Err(error) = outcome {
				std::panic::resume_unwind(error.into_panic());
			}
		})
		.await;
	}
}
