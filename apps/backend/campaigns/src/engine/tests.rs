//! Engine tests against the local Postgres (and Redis for the queue), with
//! the mail API replaced by a recording HTTP server. Each test gets its own
//! organization (deleted afterwards, even on panic) and, when it touches the
//! queue, its own throwaway BullMQ queue name. When Postgres or Redis is
//! unreachable the tests print a note and pass, like the other services.

use std::{
	collections::HashMap,
	future::Future,
	sync::{
		Arc, Mutex,
		atomic::{AtomicUsize, Ordering},
	},
	time::Duration,
};

use axum::{
	Json, Router,
	extract::State,
	http::{HeaderMap, StatusCode},
	routing::post,
};
use serde_json::{Value, json};

use super::{
	audience::SkipReason,
	claim::{self, SENDING_STALE},
	complete::maybe_complete,
	dispatch::{self, BatchResult, CampaignJob, Started},
	model::{RecipientRow, load_campaign},
	queue::{CampaignQueue, JobState},
	recipient::{BatchContext, Outcome, send_recipient},
	snapshot::{self, AudienceError},
	subscribers::{Stamp, record_failure, record_stamp},
};
use crate::{config::Config, state::AppState};

// ---- Mail API double ------------------------------------------------------

#[derive(Debug, Clone)]
struct MailCall {
	to: String,
	headers: HashMap<String, String>,
	body: Value,
}

#[derive(Default)]
struct MailServer {
	calls: Mutex<Vec<MailCall>>,
	/// Status codes for the next calls, in order (then 200).
	script: Mutex<Vec<u16>>,
	delay_ms: AtomicUsize,
}

async fn mail_handler(
	State(server): State<Arc<MailServer>>,
	headers: HeaderMap,
	Json(body): Json<Value>,
) -> (StatusCode, HeaderMap, Json<Value>) {
	let delay = server.delay_ms.load(Ordering::SeqCst);
	if delay > 0 {
		tokio::time::sleep(Duration::from_millis(delay as u64)).await;
	}
	server.calls.lock().unwrap().push(MailCall {
		to: body["to"].as_str().unwrap_or_default().to_string(),
		headers: headers
			.iter()
			.map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
			.collect(),
		body,
	});
	let status = {
		let mut script = server.script.lock().unwrap();
		if script.is_empty() {
			200
		} else {
			script.remove(0)
		}
	};
	let mut out = HeaderMap::new();
	if status == 429 {
		out.insert("retry-after", "120".parse().unwrap());
	}
	let body = if status == 200 {
		json!({"id": null})
	} else {
		json!({"message": format!("mail says {status}")})
	};
	(StatusCode::from_u16(status).unwrap(), out, Json(body))
}

impl MailServer {
	fn calls(&self) -> Vec<MailCall> {
		self.calls.lock().unwrap().clone()
	}
	fn calls_to(&self, to: &str) -> usize {
		self.calls().iter().filter(|c| c.to == to).count()
	}
	fn script(&self, codes: &[u16]) {
		*self.script.lock().unwrap() = codes.to_vec();
	}
}

// ---- Fixture --------------------------------------------------------------

struct Fixture {
	state: AppState,
	mail: Arc<MailServer>,
	org: String,
	user: String,
	domain: String,
	queue_name: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(fixture) = Fixture::create().await else {
		return;
	};
	let fixture = Arc::new(fixture);
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn create() -> Option<Self> {
		let mail = Arc::new(MailServer::default());
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.ok()?;
		let addr = listener.local_addr().ok()?;
		let app = Router::new()
			.route("/api/mail/v1/send", post(mail_handler))
			.with_state(mail.clone());
		tokio::spawn(async move { axum::serve(listener, app).await });

		let mut config = Config::from_env();
		config.base_url = format!("http://{addr}");
		config.tracking_base_url = "https://link.example.test".into();
		let mut state = crate::build_state(Arc::new(config)).ok()?;
		if reloop_service::db::ping(&state.db).await.is_err() {
			eprintln!("skipping: local Postgres not reachable");
			return None;
		}
		let suffix = cuid2::create_id();
		let queue_name = format!("campaign-send-test-{suffix}");
		state.jobs = CampaignQueue::named(&queue_name, state.jobs.redis_url(), state.redis.clone());
		let fixture = Self {
			org: format!("org_rs_cmp_{suffix}"),
			user: format!("user_rs_cmp_{suffix}"),
			domain: format!("{suffix}.example.test"),
			queue_name,
			mail,
			state,
		};
		let db = &fixture.state.db;
		sqlx::query("INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust campaigns test', $1, now())")
			.bind(&fixture.org)
			.execute(db)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
		)
		.bind(&fixture.user)
		.execute(db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO domain (id, domain, organization_id, user_id, status) VALUES ($1, $2, $3, $4, 'active')",
		)
		.bind(format!("dom_rs_cmp_{suffix}"))
		.bind(&fixture.domain)
		.bind(&fixture.org)
		.bind(&fixture.user)
		.execute(db)
		.await
		.unwrap();
		Some(fixture)
	}

	async fn cleanup(&self) {
		let db = &self.state.db;
		for statement in [
			"DELETE FROM campaign WHERE organization_id = $1",
			"DELETE FROM email_log WHERE organization_id = $1",
			"DELETE FROM contact WHERE organization_id = $1",
			"DELETE FROM domain WHERE organization_id = $1",
			"DELETE FROM organization WHERE id = $1",
		] {
			let _ = sqlx::query(statement).bind(&self.org).execute(db).await;
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(db)
			.await;
		if self.state.redis.ping().await.is_ok() {
			let _ = self.state.jobs.obliterate().await;
		}
	}

	async fn redis_up(&self) -> bool {
		let up = self.state.redis.ping().await.is_ok();
		if !up {
			eprintln!("skipping queue test: local Redis not reachable");
		}
		up
	}

	/// A campaign in `status`, CSV audience unless `audience` says otherwise.
	async fn campaign(&self, status: &str, audience: (&str, Option<&str>)) -> String {
		let id = format!("cmp_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO campaign (id, organization_id, user_id, name, subject, from_name, from_email,
			   status, audience_type, audience_target_id, content_html)
			 VALUES ($1, $2, $3, 't', 'Hello {{firstName}}', 'T', $4, $5::campaign_status,
			   $6::campaign_audience_type, $7, '<p>hi {{firstName}}</p>')",
		)
		.bind(&id)
		.bind(&self.org)
		.bind(&self.user)
		.bind(format!("news@{}", self.domain))
		.bind(status)
		.bind(audience.0)
		.bind(audience.1)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	async fn contact(&self, email: &str, status: &str) -> String {
		let id = format!("con_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO contact (id, email, status, organization_id, user_id, first_name)
			 VALUES ($1, $2, $3::contact_status, $4, $5, 'Ada')",
		)
		.bind(&id)
		.bind(email)
		.bind(status)
		.bind(&self.org)
		.bind(&self.user)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	async fn recipient(
		&self,
		campaign: &str,
		email: &str,
		contact: Option<&str>,
		status: &str,
	) -> String {
		let id = format!("crcp_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO campaign_recipient (id, campaign_id, organization_id, contact_id, email, status)
			 VALUES ($1, $2, $3, $4, $5, $6::campaign_recipient_status)",
		)
		.bind(&id)
		.bind(campaign)
		.bind(&self.org)
		.bind(contact)
		.bind(email)
		.bind(status)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	async fn make_stale(&self, recipient: &str) {
		let at = claim::now()
			- chrono::Duration::from_std(SENDING_STALE).unwrap()
			- chrono::Duration::minutes(1);
		sqlx::query("UPDATE campaign_recipient SET updated_at = $2 WHERE id = $1")
			.bind(recipient)
			.bind(at)
			.execute(&self.state.db)
			.await
			.unwrap();
	}

	async fn recipient_status(&self, id: &str) -> (String, Option<String>) {
		sqlx::query_as(
			"SELECT status::text, skip_reason::text FROM campaign_recipient WHERE id = $1",
		)
		.bind(id)
		.fetch_one(&self.state.db)
		.await
		.unwrap()
	}

	async fn counts(&self, campaign: &str) -> (String, i32, i32, i32) {
		sqlx::query_as(
			"SELECT status::text, sent_count, failed_count, skipped_count FROM campaign WHERE id = $1",
		)
		.bind(campaign)
		.fetch_one(&self.state.db)
		.await
		.unwrap()
	}

	fn job(&self, campaign: &str, api_key_id: Option<&str>) -> CampaignJob {
		CampaignJob {
			campaign_id: campaign.to_string(),
			organization_id: self.org.clone(),
			api_key_id: api_key_id.map(str::to_string),
		}
	}

	async fn send_one(&self, campaign: &str, recipient: &str, api_key_id: Option<&str>) -> Outcome {
		let campaign = load_campaign(&self.state.db, campaign)
			.await
			.unwrap()
			.unwrap();
		let row: RecipientRow =
			sqlx::query_as("SELECT id, email, contact_id FROM campaign_recipient WHERE id = $1")
				.bind(recipient)
				.fetch_one(&self.state.db)
				.await
				.unwrap();
		let ctx = BatchContext::new(&campaign, api_key_id);
		send_recipient(&self.state, &ctx, &row).await.unwrap()
	}
}

// ---- Double sends -----------------------------------------------------------

#[tokio::test]
async fn racing_workers_send_one_recipient_once() {
	with_fixture(|f| async move {
		f.mail.delay_ms.store(30, Ordering::SeqCst);
		let campaign = f.campaign("sending", ("csv", None)).await;
		let r = f
			.recipient(&campaign, "race@example.test", None, "pending")
			.await;
		let mut tasks = Vec::new();
		for _ in 0..8 {
			let (f, campaign, r) = (f.clone(), campaign.clone(), r.clone());
			tasks.push(tokio::spawn(async move {
				f.send_one(&campaign, &r, None).await
			}));
		}
		let mut sent = 0;
		for task in tasks {
			if task.await.unwrap() == Outcome::Sent {
				sent += 1;
			}
		}
		assert_eq!(sent, 1);
		assert_eq!(f.mail.calls_to("race@example.test"), 1);
		assert_eq!(f.recipient_status(&r).await.0, "sent");
		assert_eq!(f.counts(&campaign).await.1, 1);
	})
	.await;
}

#[tokio::test]
async fn concurrent_batches_send_every_recipient_exactly_once() {
	with_fixture(|f| async move {
		f.mail.delay_ms.store(5, Ordering::SeqCst);
		let campaign = f.campaign("sending", ("csv", None)).await;
		let emails: Vec<String> = (0..60).map(|i| format!("r{i}@example.test")).collect();
		for email in &emails {
			f.recipient(&campaign, email, None, "pending").await;
		}
		// Four workers (a TS and a Rust one, a stalled job picked up again...)
		// draining the same campaign at once, until nothing is left.
		let mut tasks = Vec::new();
		for _ in 0..4 {
			let (f, campaign) = (f.clone(), campaign.clone());
			tasks.push(tokio::spawn(async move {
				let job = f.job(&campaign, None);
				for _ in 0..10 {
					if dispatch::run_batch(&f.state, &job, None).await.unwrap() == BatchResult::Done
					{
						break;
					}
				}
			}));
		}
		for task in tasks {
			task.await.unwrap();
		}
		for email in &emails {
			assert_eq!(f.mail.calls_to(email), 1, "{email}");
		}
		assert_eq!(f.mail.calls().len(), emails.len());
		let (status, sent, failed, skipped) = f.counts(&campaign).await;
		assert_eq!((status.as_str(), sent, failed, skipped), ("sent", 60, 0, 0));
	})
	.await;
}

#[tokio::test]
async fn sends_carry_the_idempotency_key_and_the_launching_key() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		let r = f
			.recipient(&campaign, "idem@example.test", None, "pending")
			.await;
		assert_eq!(
			f.send_one(&campaign, &r, Some("key_launcher")).await,
			Outcome::Sent
		);
		let call = &f.mail.calls()[0];
		assert_eq!(
			call.headers["idempotency-key"],
			format!("campaign:{campaign}:{r}")
		);
		assert_eq!(call.headers["x-reloop-api-key-id"], "key_launcher");
		assert_eq!(call.headers["x-organization-id"], f.org);
		assert_eq!(call.headers["x-user-id"], f.user);
		assert!(call.headers.contains_key("x-internal-secret"));
		assert_eq!(
			call.body["tags"],
			json!([{"name": "campaign", "value": campaign}])
		);
		// A CSV recipient gets the mailto unsubscribe link and the footer.
		assert!(call.body["html"].as_str().unwrap().contains("mailto:news@"));
		assert!(
			call.body["headers"]["List-Id"]
				.as_str()
				.unwrap()
				.contains(&campaign)
		);
	})
	.await;
}

#[tokio::test]
async fn contacts_get_a_signed_one_click_link() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("all", None)).await;
		let contact = f.contact("ada@example.test", "subscribed").await;
		let r = f
			.recipient(&campaign, "ada@example.test", Some(&contact), "pending")
			.await;
		assert_eq!(f.send_one(&campaign, &r, None).await, Outcome::Sent);
		let call = &f.mail.calls()[0];
		assert!(!call.headers.contains_key("x-reloop-api-key-id"));
		assert_eq!(call.body["subject"], "Hello Ada");
		let list = call.body["headers"]["List-Unsubscribe"].as_str().unwrap();
		assert!(
			list.starts_with("<https://link.example.test/api/contacts/v1/preferences/one-click/")
		);
		assert_eq!(
			call.body["headers"]["List-Unsubscribe-Post"],
			"List-Unsubscribe=One-Click"
		);
	})
	.await;
}

// ---- Claims, cancel, stalls -------------------------------------------------

#[tokio::test]
async fn a_cancelled_campaigns_recipients_are_never_claimed() {
	with_fixture(|f| async move {
		let campaign = f.campaign("cancelled", ("csv", None)).await;
		let r = f
			.recipient(&campaign, "cx@example.test", None, "pending")
			.await;
		assert!(!claim::claim(&f.state.db, &r).await.unwrap());
		assert_eq!(f.send_one(&campaign, &r, None).await, Outcome::Ignored);
		assert!(f.mail.calls().is_empty());
		assert_eq!(f.recipient_status(&r).await.0, "pending");
	})
	.await;
}

#[tokio::test]
async fn cancel_skips_pending_and_stale_rows_but_lets_in_flight_ones_finish() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		let pending = f
			.recipient(&campaign, "p@example.test", None, "pending")
			.await;
		let in_flight = f
			.recipient(&campaign, "f@example.test", None, "sending")
			.await;
		let stale = f
			.recipient(&campaign, "s@example.test", None, "sending")
			.await;
		f.make_stale(&stale).await;

		assert_eq!(
			super::cancel(&f.state, &campaign, &f.org).await.unwrap(),
			Some(2)
		);
		assert_eq!(
			f.recipient_status(&pending).await,
			("skipped".into(), Some("cancelled".into()))
		);
		assert_eq!(f.recipient_status(&stale).await.0, "skipped");
		assert_eq!(f.recipient_status(&in_flight).await.0, "sending");
		assert!(
			claim::finish_sent(&f.state.db, &in_flight, None)
				.await
				.unwrap()
		);
		let (status, sent, _, skipped) = f.counts(&campaign).await;
		assert_eq!((status.as_str(), sent, skipped), ("cancelled", 1, 2));
		// Not cancellable twice, nor from another organization.
		assert_eq!(
			super::cancel(&f.state, &campaign, &f.org).await.unwrap(),
			None
		);
		let other = f.campaign("sending", ("csv", None)).await;
		assert_eq!(
			super::cancel(&f.state, &other, "org_someone_else")
				.await
				.unwrap(),
			None
		);
		assert_eq!(f.counts(&other).await.0, "sending");
	})
	.await;
}

#[tokio::test]
async fn a_stall_only_reclaims_stale_sending_rows() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		let fresh = f
			.recipient(&campaign, "fr@example.test", None, "sending")
			.await;
		let stale = f
			.recipient(&campaign, "st@example.test", None, "sending")
			.await;
		f.make_stale(&stale).await;
		assert_eq!(
			claim::reclaim_stale_sending(&f.state.db, &campaign)
				.await
				.unwrap(),
			1
		);
		assert_eq!(f.recipient_status(&fresh).await.0, "sending");
		assert_eq!(f.recipient_status(&stale).await.0, "pending");
		// The fresh in-flight row keeps the campaign from completing.
		assert!(!maybe_complete(&f.state.db, &campaign).await.unwrap());
	})
	.await;
}

#[tokio::test]
async fn never_sent_with_zero_recipients() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		assert!(!maybe_complete(&f.state.db, &campaign).await.unwrap());
		assert_eq!(f.counts(&campaign).await.0, "sending");
	})
	.await;
}

// ---- Send-time opt-out checks ----------------------------------------------

#[tokio::test]
async fn a_contact_who_left_the_group_is_not_emailed() {
	with_fixture(|f| async move {
		let group = format!("grp_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO \"group\" (id, name, organization_id, user_id) VALUES ($1, 'g', $2, $3)",
		)
		.bind(&group)
		.bind(&f.org)
		.bind(&f.user)
		.execute(&f.state.db)
		.await
		.unwrap();
		let contact = f.contact("left@example.test", "subscribed").await;
		sqlx::query(
			"INSERT INTO contact_group (id, contact_id, group_id, organization_id, user_id, deleted_at)
			 VALUES ($1, $2, $3, $4, $5, now())",
		)
		.bind(format!("cg_{}", cuid2::create_id()))
		.bind(&contact)
		.bind(&group)
		.bind(&f.org)
		.bind(&f.user)
		.execute(&f.state.db)
		.await
		.unwrap();
		let campaign = f.campaign("sending", ("group", Some(&group))).await;
		let r = f
			.recipient(&campaign, "left@example.test", Some(&contact), "pending")
			.await;
		assert_eq!(f.send_one(&campaign, &r, None).await, Outcome::Skipped);
		assert!(f.mail.calls().is_empty());
		assert_eq!(
			f.recipient_status(&r).await,
			("skipped".into(), Some("unsubscribed".into()))
		);
		assert_eq!(f.counts(&campaign).await.3, 1);
	})
	.await;
}

#[tokio::test]
async fn a_contact_who_unenrolled_from_the_channel_is_not_emailed() {
	with_fixture(|f| async move {
		let channel = format!("chn_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO channel (id, name, organization_id, user_id) VALUES ($1, 'c', $2, $3)",
		)
		.bind(&channel)
		.bind(&f.org)
		.bind(&f.user)
		.execute(&f.state.db)
		.await
		.unwrap();
		let contact = f.contact("unenrolled@example.test", "subscribed").await;
		sqlx::query(
			"INSERT INTO channel_subscription (id, contact_id, channel_id, organization_id, status)
			 VALUES ($1, $2, $3, $4, 'unenrolled')",
		)
		.bind(format!("cs_{}", cuid2::create_id()))
		.bind(&contact)
		.bind(&channel)
		.bind(&f.org)
		.execute(&f.state.db)
		.await
		.unwrap();
		let campaign = f.campaign("sending", ("channel", Some(&channel))).await;
		let r = f
			.recipient(
				&campaign,
				"unenrolled@example.test",
				Some(&contact),
				"pending",
			)
			.await;
		assert_eq!(f.send_one(&campaign, &r, None).await, Outcome::Skipped);
		assert!(f.mail.calls().is_empty());
	})
	.await;
}

#[tokio::test]
async fn csv_addresses_that_opted_out_are_not_emailed_whatever_their_case() {
	with_fixture(|f| async move {
		// Stored with capitals: TS matched exactly and missed it.
		f.contact("Unsub@Example.test", "unsubscribed").await;
		let suppressed = f.contact("bounce@example.test", "subscribed").await;
		sqlx::query("UPDATE contact SET suppression_reason = 'hard_bounce' WHERE id = $1")
			.bind(&suppressed)
			.execute(&f.state.db)
			.await
			.unwrap();
		let campaign = f.campaign("sending", ("csv", None)).await;
		let a = f
			.recipient(&campaign, "unsub@example.test", None, "pending")
			.await;
		let b = f
			.recipient(&campaign, "bounce@example.test", None, "pending")
			.await;
		assert_eq!(f.send_one(&campaign, &a, None).await, Outcome::Skipped);
		assert_eq!(f.send_one(&campaign, &b, None).await, Outcome::Skipped);
		assert_eq!(
			f.recipient_status(&b).await.1.as_deref(),
			Some(SkipReason::Suppressed.as_str())
		);
		assert!(f.mail.calls().is_empty());
	})
	.await;
}

#[tokio::test]
async fn a_hard_deleted_list_contact_is_not_emailed() {
	with_fixture(|f| async move {
		// contact_id is ON DELETE SET NULL: a list recipient without one was
		// deleted after the snapshot.
		let campaign = f.campaign("sending", ("all", None)).await;
		let r = f
			.recipient(&campaign, "gone@example.test", None, "pending")
			.await;
		assert_eq!(f.send_one(&campaign, &r, None).await, Outcome::Skipped);
		assert!(f.mail.calls().is_empty());
	})
	.await;
}

// ---- Mail answers -----------------------------------------------------------

#[tokio::test]
async fn rate_limits_and_quota_release_the_recipient_and_pause() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		let a = f
			.recipient(&campaign, "a@example.test", None, "pending")
			.await;
		f.recipient(&campaign, "b@example.test", None, "pending")
			.await;
		let job = f.job(&campaign, None);

		f.mail.script(&[429]);
		let next = dispatch::run_batch(&f.state, &job, None).await.unwrap();
		assert_eq!(next, BatchResult::Next(Duration::from_secs(120)));
		assert_eq!(f.recipient_status(&a).await.0, "pending");
		assert_eq!(f.mail.calls().len(), 1, "the batch stops at the first 429");

		f.mail.script(&[402]);
		let next = dispatch::run_batch(&f.state, &job, None).await.unwrap();
		assert_eq!(next, BatchResult::Next(Duration::from_secs(900)));
		assert_eq!(f.recipient_status(&a).await.0, "pending");

		f.mail.script(&[500]);
		let next = dispatch::run_batch(&f.state, &job, None).await.unwrap();
		assert_eq!(next, BatchResult::Done);
		assert_eq!(f.recipient_status(&a).await.0, "failed");
		let (status, sent, failed, _) = f.counts(&campaign).await;
		assert_eq!((status.as_str(), sent, failed), ("sent", 1, 1));
	})
	.await;
}

// ---- Start and snapshot -----------------------------------------------------

#[tokio::test]
async fn start_rejects_drafts_and_early_schedules() {
	with_fixture(|f| async move {
		let draft = f.campaign("draft", ("csv", None)).await;
		assert_eq!(
			dispatch::start(&f.state, &f.job(&draft, None))
				.await
				.unwrap(),
			Started::Rejected
		);
		assert_eq!(f.counts(&draft).await.0, "draft");

		let early = f.campaign("scheduled", ("csv", None)).await;
		sqlx::query("UPDATE campaign SET scheduled_at = $2 WHERE id = $1")
			.bind(&early)
			.bind(claim::now() + chrono::Duration::hours(2))
			.execute(&f.state.db)
			.await
			.unwrap();
		assert_eq!(
			dispatch::start(&f.state, &f.job(&early, None))
				.await
				.unwrap(),
			Started::TooEarly
		);
		assert_eq!(f.counts(&early).await.0, "scheduled");

		// Another organization's job never starts it.
		let mut foreign = f.job(&early, None);
		foreign.organization_id = "org_someone_else".into();
		assert_eq!(
			dispatch::start(&f.state, &foreign).await.unwrap(),
			Started::Rejected
		);
	})
	.await;
}

#[tokio::test]
async fn an_empty_audience_goes_back_to_draft() {
	with_fixture(|f| async move {
		f.contact("gone@example.test", "unsubscribed").await;
		let campaign = f.campaign("sending", ("all", None)).await;
		assert_eq!(
			dispatch::start(&f.state, &f.job(&campaign, None))
				.await
				.unwrap(),
			Started::AudienceFailed
		);
		let (status, ..) = f.counts(&campaign).await;
		assert_eq!(status, "draft");
		let error: Option<String> =
			sqlx::query_scalar("SELECT last_error FROM campaign WHERE id = $1")
				.bind(&campaign)
				.fetch_one(&f.state.db)
				.await
				.unwrap();
		assert!(error.unwrap().contains("No sendable recipients"));
	})
	.await;
}

#[tokio::test]
async fn snapshot_pages_through_large_audiences() {
	with_fixture(|f| async move {
		// 2,300 contacts (three pages): 100 unsubscribed are left out, 50
		// blocked are kept (skipped at send time), and a second contact
		// whose address differs only in case is deduplicated.
		sqlx::query(
			"INSERT INTO contact (id, email, status, organization_id, user_id)
			 SELECT 'con_' || $1 || '_' || i, 'bulk' || i || '@example.test',
			   (CASE WHEN i <= 100 THEN 'unsubscribed' WHEN i <= 150 THEN 'blocked' ELSE 'subscribed' END)::contact_status,
			   $2, $3
			 FROM generate_series(1, 2300) AS i",
		)
		.bind(cuid2::create_id())
		.bind(&f.org)
		.bind(&f.user)
		.execute(&f.state.db)
		.await
		.unwrap();
		f.contact("BULK2300@example.test", "subscribed").await;

		let campaign = f.campaign("sending", ("all", None)).await;
		let row = load_campaign(&f.state.db, &campaign).await.unwrap().unwrap();
		assert_eq!(snapshot::preview_count(&f.state.db, &row).await.unwrap(), 2200);
		assert_eq!(
			dispatch::start(&f.state, &f.job(&campaign, None)).await.unwrap(),
			Started::Sending
		);
		let (n, recorded): (i64, i32) = sqlx::query_as(
			"SELECT (SELECT count(*) FROM campaign_recipient WHERE campaign_id = $1), recipient_count
			 FROM campaign WHERE id = $1",
		)
		.bind(&campaign)
		.fetch_one(&f.state.db)
		.await
		.unwrap();
		assert_eq!((n, recorded), (2200, 2200));
		// Running the start again (a retried job) changes nothing.
		assert_eq!(
			dispatch::start(&f.state, &f.job(&campaign, None)).await.unwrap(),
			Started::Sending
		);
		let again: i64 = sqlx::query_scalar("SELECT count(*) FROM campaign_recipient WHERE campaign_id = $1")
			.bind(&campaign)
			.fetch_one(&f.state.db)
			.await
			.unwrap();
		assert_eq!(again, 2200);
	})
	.await;
}

#[tokio::test]
async fn a_snapshot_racing_a_cancel_leaves_no_pending_rows() {
	with_fixture(|f| async move {
		for i in 0..50 {
			f.contact(&format!("c{i}@example.test"), "subscribed").await;
		}
		let campaign = f.campaign("cancelled", ("all", None)).await;
		let row = load_campaign(&f.state.db, &campaign)
			.await
			.unwrap()
			.unwrap();
		assert_eq!(
			snapshot::snapshot(&f.state.db, &row).await.unwrap(),
			snapshot::Snapshot::Stopped
		);
		let n: i64 =
			sqlx::query_scalar("SELECT count(*) FROM campaign_recipient WHERE campaign_id = $1")
				.bind(&campaign)
				.fetch_one(&f.state.db)
				.await
				.unwrap();
		assert_eq!(n, 0);
	})
	.await;
}

#[tokio::test]
async fn invalid_targets_are_rejected() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("group", Some("grp_not_ours"))).await;
		let row = load_campaign(&f.state.db, &campaign)
			.await
			.unwrap()
			.unwrap();
		assert!(matches!(
			snapshot::preview_count(&f.state.db, &row).await,
			Err(AudienceError::Invalid(why)) if why == "Group not found in this organization."
		));
	})
	.await;
}

// ---- Stats subscribers --------------------------------------------------------

#[tokio::test]
async fn stats_count_once_and_only_for_the_claimed_organization() {
	with_fixture(|f| async move {
		let campaign = f.campaign("sending", ("csv", None)).await;
		let r = f.recipient(&campaign, "o@example.test", None, "sent").await;
		// email_log_id is an FK; link a real log row.
		let log = format!("log_{}", cuid2::create_id());
		sqlx::query(
			r#"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject)
			 SELECT $1, $1, $2, id, 'news@' || domain, '["o@example.test"]'::jsonb, 's'
			 FROM domain WHERE organization_id = $2 LIMIT 1"#,
		)
		.bind(&log)
		.bind(&f.org)
		.execute(&f.state.db)
		.await
		.unwrap();
		sqlx::query("UPDATE campaign_recipient SET email_log_id = $2 WHERE id = $1")
			.bind(&r)
			.bind(&log)
			.execute(&f.state.db)
			.await
			.unwrap();

		assert!(
			!record_stamp(&f.state.db, Stamp::Opened, &log, Some("org_other"))
				.await
				.unwrap()
		);
		assert!(
			record_stamp(&f.state.db, Stamp::Opened, &log, Some(&f.org))
				.await
				.unwrap()
		);
		assert!(
			!record_stamp(&f.state.db, Stamp::Opened, &log, None)
				.await
				.unwrap()
		);
		assert!(
			record_failure(&f.state.db, &log, None, "Bounce")
				.await
				.unwrap()
		);
		let (opened, failed): (i32, i32) =
			sqlx::query_as("SELECT opened_count, failed_count FROM campaign WHERE id = $1")
				.bind(&campaign)
				.fetch_one(&f.state.db)
				.await
				.unwrap();
		assert_eq!((opened, failed), (1, 1));
		// The only recipient is final now, so the campaign completed.
		assert_eq!(f.counts(&campaign).await.0, "sent");
	})
	.await;
}

// ---- BullMQ queue -------------------------------------------------------------

#[tokio::test]
async fn queue_follows_the_typescript_enqueue_rules() {
	with_fixture(|f| async move {
		if !f.redis_up().await {
			return;
		}
		let q = &f.state.jobs;
		let start = super::queue::start_job_id("cmp_q");
		q.enqueue_start("cmp_q", &f.org, Some("key_a"), Duration::from_secs(3600))
			.await
			.unwrap();
		assert_eq!(q.job_state(&start).await.unwrap(), Some(JobState::Delayed));
		assert!(q.has_live_start("cmp_q").await.unwrap());
		// A delayed start is replaced ("send now" on a scheduled campaign).
		q.enqueue_start("cmp_q", &f.org, Some("key_b"), Duration::ZERO)
			.await
			.unwrap();
		assert_eq!(q.job_state(&start).await.unwrap(), Some(JobState::Waiting));
		let mut conn = f.state.redis.conn().await.unwrap();
		let data: String = redis::cmd("HGET")
			.arg(format!("bull:{}:{start}", f.queue_name))
			.arg("data")
			.query_async(&mut conn)
			.await
			.unwrap();
		let data: Value = serde_json::from_str(&data).unwrap();
		assert_eq!(data["apiKeyId"], "key_b");
		assert_eq!(data["type"], "start_campaign");
		let name: String = redis::cmd("HGET")
			.arg(format!("bull:{}:{start}", f.queue_name))
			.arg("name")
			.query_async(&mut conn)
			.await
			.unwrap();
		assert_eq!(name, "start_campaign");

		assert!(!q.has_queued_send("cmp_q").await.unwrap());
		q.enqueue_batch("cmp_q", &f.org, 4, None, Duration::from_secs(60))
			.await
			.unwrap();
		assert!(q.has_queued_send("cmp_q").await.unwrap());
		assert!(!q.has_queued_send("cmp_q2").await.unwrap());

		q.cancel_jobs("cmp_q").await.unwrap();
		assert_eq!(q.job_state(&start).await.unwrap(), None);
		assert!(!q.has_queued_send("cmp_q").await.unwrap());
	})
	.await;
}

#[tokio::test]
async fn a_worker_sends_a_launched_campaign_end_to_end() {
	with_fixture(|f| async move {
		if !f.redis_up().await {
			return;
		}
		for i in 0..5 {
			f.contact(&format!("e2e{i}@example.test"), "subscribed")
				.await;
		}
		let campaign = f.campaign("sending", ("all", None)).await;
		let worker = super::start_worker(f.state.clone()).await.unwrap();
		super::enqueue_start(&f.state, &campaign, &f.org, Some("key_e2e"))
			.await
			.unwrap();
		let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
		while f.counts(&campaign).await.0 != "sent" && tokio::time::Instant::now() < deadline {
			tokio::time::sleep(Duration::from_millis(100)).await;
		}
		worker.shutdown().await;
		assert_eq!(f.counts(&campaign).await, ("sent".into(), 5, 0, 0));
		assert_eq!(f.mail.calls().len(), 5);
		assert!(
			f.mail
				.calls()
				.iter()
				.all(|c| c.headers["x-reloop-api-key-id"] == "key_e2e")
		);
	})
	.await;
}
