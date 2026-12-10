//! The ingestion side against the local stack: the subscribers' handlers
//! and the crons, called directly. Jobs that normally scan the whole
//! database run scoped to the test organization.

use std::{sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::support::{
	Cleanup, delete_organization, delete_user, insert_domain, insert_organization, insert_user,
	isolated, local_state,
};
use crate::ingest::{
	IngestContext,
	audit_log::{self, AuditLogEntry},
	cron::{cleanup_logs, clear_reputation_suspects, email_retention, reconcile_pending},
	kumomta,
	kumomta_event::KumomtaEvent,
	log_subscriber::{self, LogCreatedPayload},
	reputation::{self, Outcome, rules::Thresholds},
};
use reloop_service::bus::events;

const NATS_URL: &str = "nats://127.0.0.1:4222";

struct Fixture {
	ctx: Arc<IngestContext>,
	org: String,
	user: String,
	domain_id: String,
	domain: String,
}

impl Cleanup for Fixture {
	async fn cleanup(&self) {
		delete_organization(self.db(), &self.org).await;
		delete_user(self.db(), &self.user).await;
	}
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	if let Some(fixture) = Fixture::create().await {
		isolated(fixture, test).await;
	}
}

impl Fixture {
	async fn create() -> Option<Self> {
		let state = local_state().await?;
		let suffix = cuid2::create_id();
		let fixture = Self {
			ctx: Arc::new(IngestContext::from(&state)),
			org: format!("org_rs_ingest_{suffix}"),
			user: format!("user_rs_ingest_{suffix}"),
			domain_id: format!("dom_rs_ingest_{suffix}"),
			domain: format!("{suffix}.ingest.test"),
		};
		let db = fixture.db();
		insert_organization(db, &fixture.org).await;
		insert_user(db, &fixture.user, &format!("{}@example.test", fixture.user)).await;
		insert_domain(
			db,
			&fixture.domain_id,
			&fixture.domain,
			&fixture.org,
			&fixture.user,
		)
		.await;
		Some(fixture)
	}

	fn db(&self) -> &PgPool {
		&self.ctx.db
	}

	/// Per-domain reputation needs migration 0050
	/// (`org_reputation_notice.domain_id`).
	async fn has_domain_reputation_schema(&self) -> bool {
		let present: bool = sqlx::query_scalar(
			"SELECT EXISTS (SELECT 1 FROM information_schema.columns
			 WHERE table_name = 'org_reputation_notice' AND column_name = 'domain_id')",
		)
		.fetch_one(self.db())
		.await
		.unwrap();
		if !present {
			eprintln!(
				"skipping: database lacks migration 0050_domain_reputation (run the db migrations)"
			);
		}
		present
	}

	/// Inserts an email log; `age` back-dates `created_at`.
	async fn email(&self, status: &str, age: chrono::Duration) -> String {
		let id = format!("eml_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO email_log (
				id, message_id, organization_id, domain_id, from_email, to_emails,
				subject, status, created_at
			) VALUES ($1, $1, $2, $3, 'from@' || $4, '[\"to@example.test\"]', 'Hi',
				$5::email_status, $6)",
		)
		.bind(&id)
		.bind(&self.org)
		.bind(&self.domain_id)
		.bind(&self.domain)
		.bind(status)
		.bind((Utc::now() - age).naive_utc())
		.execute(self.db())
		.await
		.unwrap();
		id
	}

	async fn emails(&self, status: &str, count: usize) {
		sqlx::query(
			"INSERT INTO email_log (
				id, message_id, organization_id, domain_id, from_email, to_emails,
				subject, status
			)
			SELECT id, id, $1, $2, 'from@example.test', '[]', 'Bulk', $3::email_status
			FROM (SELECT 'eml_' || md5(random()::text || g::text) AS id
				  FROM generate_series(1, $4) g) ids",
		)
		.bind(&self.org)
		.bind(&self.domain_id)
		.bind(status)
		.bind(count as i32)
		.execute(self.db())
		.await
		.unwrap();
	}

	async fn email_row(&self, id: &str) -> EmailRow {
		sqlx::query_as(
			"SELECT status::text, sent_at, delivered_at, failed_at, error_message, provider_message_id
			 FROM email_log WHERE id = $1",
		)
		.bind(id)
		.fetch_one(self.db())
		.await
		.unwrap()
	}

	async fn event_types(&self, id: &str) -> Vec<String> {
		sqlx::query_scalar(
			"SELECT type::text FROM email_event WHERE email_log_id = $1 ORDER BY created_at, id",
		)
		.bind(id)
		.fetch_all(self.db())
		.await
		.unwrap()
	}

	fn kumo(&self, email_log_id: &str, kind: &str, timestamp: i64) -> KumomtaEvent {
		KumomtaEvent(json!({
			"type": kind,
			"id": format!("kumo-{email_log_id}"),
			"sender": format!("from@{}", self.domain),
			"recipient": "to@example.test",
			"response": { "code": 550, "content": "5.1.1 user unknown" },
			"headers": {
				"X-Email-Log-ID": email_log_id,
				"X-Org-ID": self.org,
				"X-Domain-ID": self.domain_id,
				"Subject": "Hi",
			},
			"timestamp": timestamp,
		}))
	}
}

#[derive(Debug, sqlx::FromRow)]
#[allow(dead_code)]
struct EmailRow {
	status: String,
	sent_at: Option<chrono::NaiveDateTime>,
	delivered_at: Option<chrono::NaiveDateTime>,
	failed_at: Option<chrono::NaiveDateTime>,
	error_message: Option<String>,
	provider_message_id: Option<String>,
}

async fn nats() -> Option<async_nats::Client> {
	tokio::time::timeout(Duration::from_secs(2), async_nats::connect(NATS_URL))
		.await
		.ok()?
		.ok()
}

/// A subscription that is registered on the server before returning.
async fn subscribe(client: &async_nats::Client, subject: &str) -> async_nats::Subscriber {
	let probe = format!("{subject}.probe.{}", cuid2::create_id());
	let sub = client.subscribe(subject.to_string()).await.unwrap();
	let mut probe_sub = client.subscribe(probe.clone()).await.unwrap();
	client.publish(probe, "1".into()).await.unwrap();
	tokio::time::timeout(Duration::from_secs(5), probe_sub.next())
		.await
		.unwrap();
	// The server handles one connection's commands in order, so `sub` is
	// registered once the probe has come back.
	sub
}

/// Next JSON message on `sub` whose `key` equals `value`.
async fn next_matching(sub: &mut async_nats::Subscriber, key: &str, value: &str) -> Option<Value> {
	tokio::time::timeout(Duration::from_secs(5), async {
		while let Some(message) = sub.next().await {
			let body: Value = serde_json::from_slice(&message.payload).ok()?;
			if body.get(key).and_then(Value::as_str) == Some(value) {
				return Some(body);
			}
		}
		None
	})
	.await
	.ok()
	.flatten()
}

fn ts(seconds: i64) -> i64 {
	1_765_000_000 + seconds
}

fn at(seconds: i64) -> chrono::NaiveDateTime {
	DateTime::from_timestamp(ts(seconds), 0)
		.unwrap()
		.naive_utc()
}

// ── audit log ───────────────────────────────────────────────────────────

#[tokio::test]
async fn audit_log_insert_redacts_api_keys() {
	with_fixture(|f| async move {
		let key = "rl_prod_AbCdEfGhIjKlMnOpQrStUvWxYz0";
		let trace = format!("trace_{}", cuid2::create_id());
		audit_log::insert(
			f.db(),
			AuditLogEntry {
				event: "api_key.created".into(),
				level: "info".into(),
				service: "api-key".into(),
				action: "created".into(),
				actor_type: "user".into(),
				organization_id: Some(f.org.clone()),
				trace_id: Some(trace.clone()),
				metadata: json!({ "key": key, "name": "Prod" }),
				request_details: Some(
					json!({ "requestBody": { "note": format!("my key {key}") } }),
				),
				..Default::default()
			},
			"development",
		)
		.await
		.unwrap();
		let (id, metadata, details, body, environment): (String, Value, Value, Value, String) =
			sqlx::query_as(
				"SELECT id, metadata, request_details, request_body, environment
				 FROM activity_log WHERE organization_id = $1",
			)
			.bind(&f.org)
			.fetch_one(f.db())
			.await
			.unwrap();
		assert_eq!(id, trace);
		assert_eq!(metadata, json!({ "key": "[redacted]", "name": "Prod" }));
		assert_eq!(
			details,
			json!({ "requestBody": { "note": "my key [redacted]" } })
		);
		assert_eq!(body, json!({ "note": "my key [redacted]" }));
		assert_eq!(environment, "development");
		for column in [metadata, details, body] {
			assert!(!column.to_string().contains(key));
		}
		// A duplicate trace id fails (primary key), as in TS.
		let duplicate = AuditLogEntry {
			event: "e".into(),
			level: "info".into(),
			trace_id: Some(trace),
			..Default::default()
		};
		assert!(
			audit_log::insert(f.db(), duplicate, "development")
				.await
				.is_err()
		);
	})
	.await;
}

#[tokio::test]
async fn log_subscriber_stores_the_payload() {
	with_fixture(|f| async move {
		let payload = LogCreatedPayload(json!({
			"event": "domain.created",
			"level": "info",
			"service": "domain",
			"action": "created",
			"actor_type": "api_key",
			"actor_id": "api_key_1",
			"organization_id": f.org,
			"resource_type": "domain",
			"resource_id": f.domain_id,
			"environment": "production",
			"requestDetails": { "ipAddress": "10.0.0.9", "statusCode": 201 },
			"extra": true,
		}));
		log_subscriber::handle(&f.ctx, payload).await.unwrap();
		// A payload without `event` is logged and skipped.
		log_subscriber::handle(&f.ctx, LogCreatedPayload(json!({ "level": "info" })))
			.await
			.unwrap();
		type Row = (String, String, String, Option<String>, Option<i32>, String);
		let rows: Vec<Row> = sqlx::query_as(
			"SELECT id, actor_type, environment, ip_address, status_code, request_body::text
				 FROM activity_log WHERE organization_id = $1",
		)
		.bind(&f.org)
		.fetch_all(f.db())
		.await
		.unwrap();
		assert_eq!(rows.len(), 1);
		let (id, actor_type, environment, ip, status, body) = &rows[0];
		assert!(id.starts_with("req_"));
		assert_eq!(actor_type, "api_key");
		assert_eq!(environment, "production");
		assert_eq!(ip.as_deref(), Some("10.0.0.9"));
		assert_eq!(*status, Some(201));
		assert_eq!(body, "{}");
	})
	.await;
}

#[tokio::test]
async fn cleanup_deletes_only_logs_past_retention() {
	with_fixture(|f| async move {
		for (id, days) in [("old", 101), ("edge", 99), ("new", 0)] {
			sqlx::query(
				"INSERT INTO activity_log (id, event, level, organization_id, created_at)
				 VALUES ($1, 'e', 'info', $2, now() - make_interval(days => $3))",
			)
			.bind(format!("{id}_{}", f.org))
			.bind(&f.org)
			.bind(days)
			.execute(f.db())
			.await
			.unwrap();
		}
		let deleted = cleanup_logs::cleanup_old_logs_in(f.db(), 100, Some(&f.org))
			.await
			.unwrap();
		assert_eq!(deleted, 1);
		let left: Vec<String> = sqlx::query_scalar(
			"SELECT id FROM activity_log WHERE organization_id = $1 ORDER BY id",
		)
		.bind(&f.org)
		.fetch_all(f.db())
		.await
		.unwrap();
		assert_eq!(left, [format!("edge_{}", f.org), format!("new_{}", f.org)]);
	})
	.await;
}

// ── kumomta ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn kumomta_reception_then_delivery() {
	with_fixture(|f| async move {
		let id = f.email("pending", chrono::Duration::zero()).await;
		kumomta::handle(&f.ctx, f.kumo(&id, "Reception", ts(0)))
			.await
			.unwrap();
		let row = f.email_row(&id).await;
		assert_eq!(row.status, "sent");
		assert_eq!(row.sent_at, Some(at(0)));
		assert_eq!(row.provider_message_id, Some(format!("kumo-{id}")));

		kumomta::handle(&f.ctx, f.kumo(&id, "TransientFailure", ts(1)))
			.await
			.unwrap();
		assert_eq!(f.email_row(&id).await.status, "sent");

		kumomta::handle(&f.ctx, f.kumo(&id, "Delivery", ts(2)))
			.await
			.unwrap();
		let row = f.email_row(&id).await;
		assert_eq!(row.status, "delivered");
		assert_eq!(row.delivered_at, Some(at(2)));
		assert_eq!(f.event_types(&id).await, ["sent", "deferred", "delivered"]);

		let metadata: Value = sqlx::query_scalar(
			"SELECT metadata FROM email_event WHERE email_log_id = $1 AND type = 'delivered'",
		)
		.bind(&id)
		.fetch_one(f.db())
		.await
		.unwrap();
		assert_eq!(metadata["source"], "kumomta");
		assert_eq!(metadata["kumoType"], "Delivery");
		assert_eq!(metadata["response"]["code"], 550);
		assert_eq!(metadata["timestamp"], ts(2));
	})
	.await;
}

#[tokio::test]
async fn kumomta_late_reception_does_not_roll_back_delivery() {
	with_fixture(|f| async move {
		let id = f.email("pending", chrono::Duration::zero()).await;
		kumomta::handle(&f.ctx, f.kumo(&id, "Delivery", ts(5)))
			.await
			.unwrap();
		kumomta::handle(&f.ctx, f.kumo(&id, "Reception", ts(4)))
			.await
			.unwrap();
		let row = f.email_row(&id).await;
		assert_eq!(row.status, "delivered");
		// Filled in as in-order processing would have.
		assert_eq!(row.sent_at, Some(at(4)));
		assert_eq!(row.delivered_at, Some(at(5)));

		// Same second: lifecycle order decides (delivered beats sent).
		let id = f.email("pending", chrono::Duration::zero()).await;
		kumomta::handle(&f.ctx, f.kumo(&id, "Delivery", ts(7)))
			.await
			.unwrap();
		kumomta::handle(&f.ctx, f.kumo(&id, "Reception", ts(7)))
			.await
			.unwrap();
		assert_eq!(f.email_row(&id).await.status, "delivered");

		// A later bounce (e.g. OOB) still wins over delivery.
		kumomta::handle(&f.ctx, f.kumo(&id, "OOB", ts(60)))
			.await
			.unwrap();
		let row = f.email_row(&id).await;
		assert_eq!(row.status, "bounced");
		assert_eq!(
			row.error_message.as_deref(),
			Some("SMTP 550 — 5.1.1 user unknown")
		);
	})
	.await;
}

#[tokio::test]
async fn kumomta_concurrent_records_end_in_the_latest_status() {
	with_fixture(|f| async move {
		for _ in 0..5 {
			let id = f.email("pending", chrono::Duration::zero()).await;
			let records = [
				("Feedback", 30),
				("Delivery", 20),
				("Reception", 10),
				("TransientFailure", 15),
			];
			let handles: Vec<_> = records
				.into_iter()
				.map(|(kind, second)| {
					let (ctx, event) = (f.ctx.clone(), f.kumo(&id, kind, ts(second)));
					tokio::spawn(async move { kumomta::handle(&ctx, event).await })
				})
				.collect();
			for handle in handles {
				handle.await.unwrap().unwrap();
			}
			let row = f.email_row(&id).await;
			assert_eq!(row.status, "spam");
			assert_eq!(row.sent_at, Some(at(10)));
			assert_eq!(row.delivered_at, Some(at(20)));
			assert_eq!(
				row.error_message.as_deref(),
				Some("Feedback loop: 5.1.1 user unknown")
			);
			assert_eq!(f.event_types(&id).await.len(), 4);
		}
	})
	.await;
}

#[tokio::test]
async fn kumomta_bounce_publishes_email_failed() {
	let Some(client) = nats().await else {
		eprintln!("skipping: NATS not reachable at {NATS_URL}");
		return;
	};
	with_fixture(|f| async move {
		let mut sub = subscribe(&client, events::EMAIL_FAILED).await;
		let id = f.email("sent", chrono::Duration::zero()).await;
		kumomta::handle(&f.ctx, f.kumo(&id, "Bounce", ts(0)))
			.await
			.unwrap();
		let message = next_matching(&mut sub, "emailLogId", &id)
			.await
			.expect("email.failed not published");
		assert_eq!(message["organizationId"], f.org.as_str());
		assert_eq!(message["errorMessage"], "SMTP 550 — 5.1.1 user unknown");
		assert_eq!(f.email_row(&id).await.status, "bounced");
	})
	.await;
}

#[tokio::test]
async fn kumomta_resolves_by_provider_id_and_tolerates_unknown_emails() {
	with_fixture(|f| async move {
		let id = f.email("pending", chrono::Duration::zero()).await;
		kumomta::handle(&f.ctx, f.kumo(&id, "Reception", ts(0)))
			.await
			.unwrap();
		// No header: found through provider_message_id set by Reception.
		let event = KumomtaEvent(json!({ "type": "Delivery", "id": format!("kumo-{id}") }));
		kumomta::handle(&f.ctx, event).await.unwrap();
		assert_eq!(f.email_row(&id).await.status, "delivered");
		// Unknown email, junk and empty records: logged, no panic, no rows.
		for event in [
			json!({ "type": "Delivery", "headers": { "X-Email-Log-ID": "eml_missing" } }),
			json!({ "type": "Rejection" }),
			json!({}),
			json!([1, 2]),
		] {
			kumomta::handle(&f.ctx, KumomtaEvent(event)).await.unwrap();
		}
	})
	.await;
}

// ── reconcile-pending ───────────────────────────────────────────────────

#[tokio::test]
async fn reconcile_fails_only_stuck_pending_without_events() {
	with_fixture(|f| async move {
		let stuck = f.email("pending", chrono::Duration::minutes(20)).await;
		let recent = f.email("pending", chrono::Duration::minutes(5)).await;
		let deferred = f.email("pending", chrono::Duration::minutes(20)).await;
		kumomta::handle(&f.ctx, f.kumo(&deferred, "TransientFailure", ts(0)))
			.await
			.unwrap();
		let sent = f.email("sent", chrono::Duration::minutes(20)).await;

		let reconciled = reconcile_pending::reconcile_stuck_pending_in(f.db(), Some(&f.org))
			.await
			.unwrap();
		assert_eq!(
			reconciled,
			[reconcile_pending::Reconciled {
				id: stuck.clone(),
				organization_id: f.org.clone(),
			}]
		);
		let row = f.email_row(&stuck).await;
		assert_eq!(row.status, "failed");
		assert!(row.failed_at.is_some());
		assert_eq!(
			row.error_message.as_deref(),
			Some("No Reception from KumoMTA within 15 minutes (stuck pending, auto-reconciled)")
		);
		for (id, status) in [
			(&recent, "pending"),
			(&deferred, "pending"),
			(&sent, "sent"),
		] {
			assert_eq!(f.email_row(id).await.status, status);
		}
		// A late Reception still moves it on, as in TS.
		kumomta::handle(&f.ctx, f.kumo(&stuck, "Reception", ts(0)))
			.await
			.unwrap();
		assert_eq!(f.email_row(&stuck).await.status, "sent");
	})
	.await;
}

/// More deferred stuck rows than one batch holds must not hide an orphan:
/// rows with events are filtered in the query, before the batch limit.
#[tokio::test]
async fn reconcile_reaches_orphans_behind_many_deferred_emails() {
	with_fixture(|f| async move {
		let db = f.db();
		sqlx::query(
			"INSERT INTO email_log (
				id, message_id, organization_id, domain_id, from_email, to_emails,
				subject, status, created_at
			)
			SELECT id, id, $1, $2, 'from@example.test', '[]', 'Deferred', 'pending',
				now() - interval '1 hour'
			FROM (SELECT 'eml_' || md5(random()::text || g::text) AS id
				  FROM generate_series(1, 150) g) ids",
		)
		.bind(&f.org)
		.bind(&f.domain_id)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO email_event (id, email_log_id, type, metadata, created_at)
			 SELECT 'ev_' || id, id, 'deferred', '{}', now() FROM email_log
			 WHERE organization_id = $1 AND subject = 'Deferred'",
		)
		.bind(&f.org)
		.execute(db)
		.await
		.unwrap();
		let orphan = f.email("pending", chrono::Duration::minutes(20)).await;

		let reconciled = reconcile_pending::reconcile_stuck_pending_in(db, Some(&f.org))
			.await
			.unwrap();
		assert_eq!(
			reconciled
				.iter()
				.map(|row| row.id.as_str())
				.collect::<Vec<_>>(),
			[orphan.as_str()]
		);
		let still_pending: i64 = sqlx::query_scalar(
			"SELECT count(*) FROM email_log WHERE organization_id = $1 AND status = 'pending'",
		)
		.bind(&f.org)
		.fetch_one(db)
		.await
		.unwrap();
		assert_eq!(still_pending, 150);
	})
	.await;
}

// ── email retention ─────────────────────────────────────────────────────

#[tokio::test]
async fn retention_deletes_per_plan_and_keeps_threads_and_billing() {
	with_fixture(|f| async move {
		let db = f.db();
		let day = chrono::Duration::days(1);
		// No plan row: 45 days.
		let expired = f.email("delivered", day * 46).await;
		let kept = f.email("delivered", day * 44).await;
		let threaded = f.email("delivered", day * 100).await;
		let billed = f.email("delivered", day * 50).await;

		let thread = format!("thr_{}", cuid2::create_id());
		sqlx::query("INSERT INTO email_thread (id, organization_id) VALUES ($1, $2)")
			.bind(&thread)
			.bind(&f.org)
			.execute(db)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO thread_message (id, thread_id, direction, from_email, email_log_id)
			 VALUES ($1, $2, 'outbound', 'a@b.c', $3)",
		)
		.bind(format!("tm_{}", cuid2::create_id()))
		.bind(&thread)
		.bind(&threaded)
		.execute(db)
		.await
		.unwrap();
		let credits = format!("oc_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO organization_credits (id, organization_id, current_period_end)
			 VALUES ($1, $2, now() + interval '30 days')",
		)
		.bind(&credits)
		.bind(&f.org)
		.execute(db)
		.await
		.unwrap();
		let send = format!("esn_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO email_send (id, organization_id, organization_credits_id, recipient_email, email_log_id)
			 VALUES ($1, $2, $3, 'to@example.test', $4)",
		)
		.bind(&send)
		.bind(&f.org)
		.bind(&credits)
		.bind(&billed)
		.execute(db)
		.await
		.unwrap();

		let counted = email_retention::count_expired(db).await.unwrap();
		assert!(counted.contains(&(f.org.clone(), 2)), "{counted:?}");

		let deleted = email_retention::delete_expired_in(db, Some(&f.org)).await.unwrap();
		assert_eq!(deleted, 2);
		let left: Vec<String> =
			sqlx::query_scalar("SELECT id FROM email_log WHERE organization_id = $1")
				.bind(&f.org)
				.fetch_all(db)
				.await
				.unwrap();
		assert!(left.contains(&kept) && left.contains(&threaded));
		assert!(!left.contains(&expired) && !left.contains(&billed));
		let link: Option<String> =
			sqlx::query_scalar("SELECT email_log_id FROM email_send WHERE id = $1")
				.bind(&send)
				.fetch_one(db)
				.await
				.unwrap();
		assert_eq!(link, None);

		// A plan with 10 days retention expires the 44-day-old log too.
		sqlx::query(
			"INSERT INTO organization_plan (id, organization_id, data_retention_days)
			 VALUES ($1, $2, 10)",
		)
		.bind(format!("op_{}", cuid2::create_id()))
		.bind(&f.org)
		.execute(db)
		.await
		.unwrap();
		let recent = f.email("delivered", day * 9).await;
		assert_eq!(
			email_retention::delete_expired_in(db, Some(&f.org)).await.unwrap(),
			1
		);
		let left: Vec<String> =
			sqlx::query_scalar("SELECT id FROM email_log WHERE organization_id = $1 ORDER BY id")
				.bind(&f.org)
				.fetch_all(db)
				.await
				.unwrap();
		let mut expected = vec![threaded.clone(), recent];
		expected.sort();
		assert_eq!(left, expected);
	})
	.await;
}

// ── reputation ──────────────────────────────────────────────────────────

#[tokio::test]
async fn reputation_pauses_a_domain_once_under_a_burst() {
	with_fixture(|f| async move {
		if !f.has_domain_reputation_schema().await {
			return;
		}
		// 94 delivered + 6 bounced = 6% bounce rate over 100 sent → block.
		f.emails("delivered", 94).await;
		f.emails("bounced", 6).await;
		let bounce = f.email("pending", chrono::Duration::zero()).await;
		let handles: Vec<_> = (0..8)
			.map(|_| {
				let (ctx, event) = (f.ctx.clone(), f.kumo(&bounce, "Bounce", ts(0)));
				tokio::spawn(async move {
					reputation::process(&ctx, &event, &Thresholds::DEFAULT).await
				})
			})
			.collect();
		let mut paused = Vec::new();
		for handle in handles {
			match handle.await.unwrap().unwrap() {
				Outcome::Paused { ttl_seconds, .. } => paused.push(ttl_seconds),
				Outcome::AlreadyPaused => {}
				other => panic!("unexpected {other:?}"),
			}
		}
		assert_eq!(paused, [3600]);

		let (blocks, reason, sent, bounced, window): (i64, String, i32, i32, String) =
			sqlx::query_as(
				"SELECT count(*) OVER (), reason::text, sent_count, bounced_count, \"window\"::text
				 FROM org_sending_block WHERE domain_id = $1",
			)
			.bind(&f.domain_id)
			.fetch_one(f.db())
			.await
			.unwrap();
		assert_eq!((blocks, reason.as_str(), sent, bounced, window.as_str()), (1, "bounce_rate", 100, 6, "24h"));

		let (suspect, category, why): (bool, Option<String>, Option<String>) = sqlx::query_as(
			"SELECT is_suspect, suspect_category, suspect_reason FROM organization WHERE id = $1",
		)
		.bind(&f.org)
		.fetch_one(f.db())
		.await
		.unwrap();
		assert!(suspect);
		assert_eq!(category.as_deref(), Some("reputation"));
		let why = why.unwrap();
		assert!(
			why.starts_with(&format!(
				"Sending paused for {0}: bounce_rate over threshold ({0}: 100 sent / 24h, 6 bounced (6.00%), 0 complaints (0.00%)). Cooldown until ",
				f.domain
			)),
			"{why}"
		);
		let notices: Vec<i16> = sqlx::query_scalar(
			"SELECT level FROM org_reputation_notice WHERE domain_id = $1",
		)
		.bind(&f.domain_id)
		.fetch_all(f.db())
		.await
		.unwrap();
		assert_eq!(notices, [4]);

		// While paused, the flag stays; once the pause expires, the cron
		// clears it, and the next pause escalates to 24h.
		let cleared = clear_reputation_suspects::clear_expired_reputation_suspects(f.db(), Utc::now())
			.await
			.unwrap();
		assert!(!cleared.contains(&f.org));
		sqlx::query(
			"UPDATE org_sending_block SET expires_at = expires_at - interval '2 hours' WHERE domain_id = $1",
		)
		.bind(&f.domain_id)
		.execute(f.db())
		.await
		.unwrap();
		let cleared = clear_reputation_suspects::clear_expired_reputation_suspects(f.db(), Utc::now())
			.await
			.unwrap();
		assert!(cleared.contains(&f.org));
		let suspect: bool = sqlx::query_scalar("SELECT is_suspect FROM organization WHERE id = $1")
			.bind(&f.org)
			.fetch_one(f.db())
			.await
			.unwrap();
		assert!(!suspect);

		let outcome = reputation::process(&f.ctx, &f.kumo(&bounce, "Bounce", ts(1)), &Thresholds::DEFAULT)
			.await
			.unwrap();
		assert!(matches!(outcome, Outcome::Paused { ttl_seconds: 86400, .. }), "{outcome:?}");
	})
	.await;
}

#[tokio::test]
async fn reputation_warns_once_per_level() {
	// The warning notice publish is not best-effort (as in TS).
	if nats().await.is_none() {
		eprintln!("skipping: NATS not reachable at {NATS_URL}");
		return;
	}
	with_fixture(|f| async move {
		if !f.has_domain_reputation_schema().await {
			return;
		}
		// 3.5% bounce rate: level 1 warning.
		f.emails("delivered", 193).await;
		f.emails("bounced", 7).await;
		let bounce = f.email("pending", chrono::Duration::zero()).await;
		let event = f.kumo(&bounce, "Bounce", ts(0));
		let handles: Vec<_> = (0..5)
			.map(|_| {
				let (ctx, event) = (f.ctx.clone(), event.clone());
				tokio::spawn(async move {
					reputation::process(&ctx, &event, &Thresholds::DEFAULT).await
				})
			})
			.collect();
		let mut sent = 0;
		for handle in handles {
			match handle.await.unwrap().unwrap() {
				Outcome::Warned {
					notice_level: 1,
					notice_id,
				} => sent += usize::from(notice_id.is_some()),
				other => panic!("unexpected {other:?}"),
			}
		}
		assert_eq!(sent, 1);

		// Climbing to level 2 (3.9%) sends again.
		f.emails("bounced", 1).await;
		let outcome = reputation::process(&f.ctx, &event, &Thresholds::DEFAULT)
			.await
			.unwrap();
		assert!(
			matches!(
				outcome,
				Outcome::Warned {
					notice_level: 2,
					notice_id: Some(_)
				}
			),
			"{outcome:?}"
		);
		let levels: Vec<i16> = sqlx::query_scalar(
			"SELECT level FROM org_reputation_notice WHERE domain_id = $1 ORDER BY level",
		)
		.bind(&f.domain_id)
		.fetch_all(f.db())
		.await
		.unwrap();
		assert_eq!(levels, [1, 2]);
		let blocks: i64 =
			sqlx::query_scalar("SELECT count(*) FROM org_sending_block WHERE domain_id = $1")
				.bind(&f.domain_id)
				.fetch_one(f.db())
				.await
				.unwrap();
		assert_eq!(blocks, 0);
	})
	.await;
}

#[tokio::test]
async fn reputation_skips_non_signals_and_unresolved_records() {
	with_fixture(|f| async move {
		let id = f.email("sent", chrono::Duration::zero()).await;
		let process = |event: KumomtaEvent| {
			let ctx = f.ctx.clone();
			async move {
				reputation::process(&ctx, &event, &Thresholds::DEFAULT)
					.await
					.unwrap()
			}
		};
		assert_eq!(
			process(f.kumo(&id, "Delivery", ts(0))).await,
			Outcome::NotASignal
		);
		assert_eq!(
			process(KumomtaEvent(json!({ "type": "Bounce" }))).await,
			Outcome::Unresolved
		);
		// Resolved from the email row when only the log id header is present.
		let event = KumomtaEvent(json!({ "type": "Bounce", "headers": { "X-Email-Log-ID": id } }));
		assert_eq!(process(event).await, Outcome::Healthy);
	})
	.await;
}

// ── P3: statusCode coercion ─────────────────────────────────────────────

#[tokio::test]
async fn log_subscriber_coerces_or_drops_status_codes_and_keeps_the_row() {
	with_fixture(|f| async move {
		for (event, status) in [
			("status.string", json!("200")),
			("status.word", json!("OK")),
			("status.fraction", json!(200.5)),
			("status.huge", json!(1e12)),
		] {
			let payload = LogCreatedPayload(json!({
				"event": event,
				"level": "info",
				"organization_id": f.org,
				"requestDetails": { "statusCode": status },
			}));
			log_subscriber::handle(&f.ctx, payload).await.unwrap();
		}
		let rows: Vec<(String, Option<i32>)> = sqlx::query_as(
			"SELECT event, status_code FROM activity_log WHERE organization_id = $1 ORDER BY event",
		)
		.bind(&f.org)
		.fetch_all(f.db())
		.await
		.unwrap();
		assert_eq!(
			rows,
			[
				("status.fraction".to_string(), None),
				("status.huge".to_string(), None),
				("status.string".to_string(), Some(200)),
				("status.word".to_string(), None),
			]
		);
	})
	.await;
}

// ── S6e: forged X-Org-ID / X-Domain-ID ──────────────────────────────────

#[tokio::test]
async fn kumomta_skips_records_whose_headers_contradict_the_email() {
	with_fixture(|f| async move {
		let id = f.email("sent", chrono::Duration::zero()).await;
		for (name, forged) in [("X-Org-ID", "org_victim"), ("X-Domain-ID", "dom_victim")] {
			let mut event = f.kumo(&id, "Bounce", ts(0));
			event.0["headers"][name] = json!(forged);
			kumomta::handle(&f.ctx, event).await.unwrap();
		}
		assert_eq!(f.email_row(&id).await.status, "sent");
		assert!(f.event_types(&id).await.is_empty());
		// The genuine record still applies.
		kumomta::handle(&f.ctx, f.kumo(&id, "Bounce", ts(1)))
			.await
			.unwrap();
		assert_eq!(f.email_row(&id).await.status, "bounced");
	})
	.await;
}

#[tokio::test]
async fn reputation_ignores_records_that_claim_another_organization() {
	with_fixture(|f| async move {
		if !f.has_domain_reputation_schema().await {
			return;
		}
		// Enough bounces to pause the domain, if the record were trusted.
		f.emails("delivered", 90).await;
		f.emails("bounced", 10).await;
		let id = f.email("bounced", chrono::Duration::zero()).await;
		let mut forged = f.kumo(&id, "Bounce", ts(0));
		forged.0["headers"]["X-Org-ID"] = json!("org_victim");
		assert_eq!(
			reputation::process(&f.ctx, &forged, &Thresholds::DEFAULT)
				.await
				.unwrap(),
			Outcome::Mismatched
		);
		let mut forged_meta = f.kumo(&id, "Bounce", ts(0));
		forged_meta.0["meta"] = json!({ "X-Domain-ID": "dom_victim" });
		assert_eq!(
			reputation::process(&f.ctx, &forged_meta, &Thresholds::DEFAULT)
				.await
				.unwrap(),
			Outcome::Mismatched
		);
		// Headers without any email row are never trusted on their own.
		let orphan = KumomtaEvent(json!({
			"type": "Bounce",
			"headers": { "X-Org-ID": f.org, "X-Domain-ID": f.domain_id },
		}));
		assert_eq!(
			reputation::process(&f.ctx, &orphan, &Thresholds::DEFAULT)
				.await
				.unwrap(),
			Outcome::Unresolved
		);
		let blocks: i64 =
			sqlx::query_scalar("SELECT count(*) FROM org_sending_block WHERE domain_id = $1")
				.bind(&f.domain_id)
				.fetch_one(f.db())
				.await
				.unwrap();
		assert_eq!(blocks, 0);
	})
	.await;
}
