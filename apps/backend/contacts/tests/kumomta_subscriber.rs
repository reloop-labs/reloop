//! The Kumo subscriber against the local Postgres (and NATS for the wiring
//! test). Each test makes its own organizations, users, domains and emails
//! and deletes them afterwards, even when it panics. When the stack is
//! unreachable the tests print a note and pass.

use std::{future::Future, sync::Arc, time::Duration};

use be_contacts::{
	config::Config,
	subscribers::kumomta::{self, RecipientResult},
};
use futures_util::StreamExt;
use reloop_service::{bus::events, kumomta::KumoRecord};
use serde_json::{Value, json};
use sqlx::PgPool;

struct Fixture {
	db: PgPool,
	nats_url: String,
	suffix: String,
	org: String,
	other_org: String,
	member: String,
	/// Member of `other_org` only.
	outsider: String,
	domain: String,
	other_domain: String,
	/// `email_log` of `org`, sent by `member`.
	email: String,
	/// `email_log` of `org`, sent with an API key of `org` (no user).
	key_email: String,
	/// `email_log` of `org` whose user is not a member of `org`.
	stray_email: String,
	/// `email_log` of `other_org`.
	other_email: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let config = Config::from_env();
	let Ok(db) = reloop_service::db::connect_lazy(&config.pg_url) else {
		return;
	};
	if reloop_service::db::ping(&db).await.is_err() {
		eprintln!("skipping: local Postgres not reachable");
		return;
	}
	let s = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		db,
		nats_url: config.nats_url.clone(),
		org: format!("org_rs_kumo_{s}"),
		other_org: format!("org_rs_kumo2_{s}"),
		member: format!("user_rs_kumo_{s}"),
		outsider: format!("user_rs_kumo2_{s}"),
		domain: format!("dom_rs_kumo_{s}"),
		other_domain: format!("dom_rs_kumo2_{s}"),
		email: format!("eml_rs_kumo_{s}"),
		key_email: format!("eml_rs_kumo_key_{s}"),
		stray_email: format!("eml_rs_kumo_stray_{s}"),
		other_email: format!("eml_rs_kumo2_{s}"),
		suffix: s,
	});
	fixture.insert().await;
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn exec(&self, sql: &str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(&self.db).await.unwrap();
	}

	async fn insert(&self) {
		for (org, user, domain) in [
			(&self.org, &self.member, &self.domain),
			(&self.other_org, &self.outsider, &self.other_domain),
		] {
			self.exec(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust kumo test', $1, now())",
				&[org],
			)
			.await;
			self.exec(
				"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
				&[user],
			)
			.await;
			self.exec(
				"INSERT INTO member (id, organization_id, user_id, role, created_at) VALUES ('mem_' || $2, $1, $2, 'owner', now())",
				&[org, user],
			)
			.await;
			self.exec(
				"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $1 || '.example.test', $2, $3)",
				&[domain, org, user],
			)
			.await;
		}
		let key = format!("key_rs_kumo_{}", self.suffix);
		self.exec(
			"INSERT INTO apikey (id, key, user_id, organization_id, created_at, updated_at) VALUES ($1, $1, $2, $3, now(), now())",
			&[&key, &self.member, &self.org],
		)
		.await;
		let emails = [
			(
				&self.email,
				&self.org,
				&self.domain,
				Some(self.member.as_str()),
				None,
			),
			(
				&self.key_email,
				&self.org,
				&self.domain,
				None,
				Some(key.as_str()),
			),
			(
				&self.stray_email,
				&self.org,
				&self.domain,
				Some(self.outsider.as_str()),
				None,
			),
			(
				&self.other_email,
				&self.other_org,
				&self.other_domain,
				Some(self.outsider.as_str()),
				None,
			),
		];
		for (id, org, domain, user, apikey) in emails {
			sqlx::query(
				"INSERT INTO email_log (id, message_id, organization_id, domain_id, user_id, apikey_id, \
				 from_email, to_emails, subject, provider_message_id) \
				 VALUES ($1, $1, $2, $3, $4, $5, 'from@example.test', \
				 '[\"To.One@Example.test\", \"two@example.test\"]'::jsonb, 'Hi', 'kumo_' || $1)",
			)
			.bind(id)
			.bind(org)
			.bind(domain)
			.bind(user)
			.bind(apikey)
			.execute(&self.db)
			.await
			.unwrap();
		}
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
				.bind(org)
				.execute(&self.db)
				.await;
		}
		for user in [&self.member, &self.outsider] {
			let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
				.bind(user)
				.execute(&self.db)
				.await;
		}
	}

	/// A unique recipient address for this test run.
	fn addr(&self, local: &str) -> String {
		format!("{local}.{}@example.test", self.suffix)
	}

	fn record(&self, kind: &str, email_log: &str, recipient: &str) -> KumoRecord {
		KumoRecord(json!({
			"type": kind,
			"id": format!("kumo_{email_log}"),
			"recipient": recipient,
			"headers": { "X-Email-Log-ID": email_log },
		}))
	}

	async fn process(&self, record: &KumoRecord) -> Vec<RecipientResult> {
		kumomta::process(&self.db, record).await.unwrap()
	}

	/// `(organization_id, status, suppression_reason, deleted)` of every
	/// contact with this address, across all organizations.
	async fn contacts(&self, email: &str) -> Vec<(String, String, Option<String>, bool)> {
		let mut rows: Vec<(String, String, Option<String>, bool)> = sqlx::query_as(
			"SELECT organization_id, status::text, suppression_reason::text, deleted_at IS NOT NULL \
			   FROM contact WHERE email = $1",
		)
		.bind(email)
		.fetch_all(&self.db)
		.await
		.unwrap();
		rows.sort();
		rows
	}

	async fn insert_contact(&self, org: &str, email: &str, status: &str, deleted: bool) {
		let user = if org == self.org {
			&self.member
		} else {
			&self.outsider
		};
		sqlx::query(
			"INSERT INTO contact (id, email, status, organization_id, user_id, deleted_at) \
			 VALUES ($1, $2, $3::contact_status, $4, $5, CASE WHEN $6 THEN now() END)",
		)
		.bind(format!("con_rs_kumo_{}", cuid2::create_id()))
		.bind(email)
		.bind(status)
		.bind(org)
		.bind(user)
		.bind(deleted)
		.execute(&self.db)
		.await
		.unwrap();
	}
}

fn status(org: &str, status: &str, reason: Option<&str>) -> (String, String, Option<String>, bool) {
	(
		org.to_string(),
		status.to_string(),
		reason.map(str::to_string),
		false,
	)
}

#[tokio::test]
async fn delivery_creates_a_normalized_subscribed_contact_once() {
	with_fixture(|f| async move {
		let email = f.addr("new");
		let record = f.record(
			"Delivery",
			&f.email,
			&format!("  {}  ", email.to_uppercase()),
		);

		let first = f.process(&record).await;
		assert_eq!(first.len(), 1);
		assert!(first[0].auto_created.created);
		assert_eq!(first[0].auto_created.email, email);
		assert_eq!(first[0].auto_created.organization_id, f.org);
		assert!(first[0].deliverability_updated.is_none());
		assert_eq!(
			f.contacts(&email).await,
			vec![status(&f.org, "subscribed", None)]
		);
		let owner: String = sqlx::query_scalar("SELECT user_id FROM contact WHERE email = $1")
			.bind(&email)
			.fetch_one(&f.db)
			.await
			.unwrap();
		assert_eq!(owner, f.member);

		// Redelivery: same rows, reported as not created.
		let again = f.process(&record).await;
		assert_eq!(again.len(), 1);
		assert!(!again[0].auto_created.created);
		assert_eq!(
			again[0].auto_created.contact_id,
			first[0].auto_created.contact_id
		);
		assert_eq!(f.contacts(&email).await.len(), 1);
	})
	.await;
}

#[tokio::test]
async fn bounces_suppress_only_subscribed_contacts() {
	with_fixture(|f| async move {
		let subscribed = f.addr("sub");
		let unsubscribed = f.addr("unsub");
		let blocked = f.addr("blocked");
		f.insert_contact(&f.org, &subscribed, "subscribed", false)
			.await;
		f.insert_contact(&f.org, &unsubscribed, "unsubscribed", false)
			.await;
		f.insert_contact(&f.org, &blocked, "blocked", false).await;

		let r = f.process(&f.record("Bounce", &f.email, &subscribed)).await;
		let updated = r[0].deliverability_updated.as_ref().unwrap();
		assert!(updated.suppressed);
		assert_eq!(updated.deliverability, "bounced");
		assert!(!r[0].auto_created.created);
		assert_eq!(
			f.contacts(&subscribed).await,
			vec![status(&f.org, "blocked", Some("hard_bounce"))]
		);

		// A later complaint keeps the first reason; redelivery suppresses nothing.
		let r = f
			.process(&f.record("Feedback", &f.email, &subscribed))
			.await;
		assert!(!r[0].deliverability_updated.as_ref().unwrap().suppressed);
		assert_eq!(
			f.contacts(&subscribed).await,
			vec![status(&f.org, "blocked", Some("hard_bounce"))]
		);

		for (email, was) in [(&unsubscribed, "unsubscribed"), (&blocked, "blocked")] {
			for kind in ["Delivery", "Bounce", "Feedback"] {
				f.process(&f.record(kind, &f.email, email)).await;
			}
			assert_eq!(
				f.contacts(email).await,
				vec![status(&f.org, was, None)],
				"{was}"
			);
		}
	})
	.await;
}

#[tokio::test]
async fn over_quota_suppresses_with_mailbox_full() {
	with_fixture(|f| async move {
		let email = f.addr("full");
		let mut record = f.record("TransientFailure", &f.email, &email);
		record.0["response"] = json!({ "content": "452 4.2.2 The email account is OverQuotaTemp" });
		let r = f.process(&record).await;
		assert!(r[0].auto_created.created);
		assert!(r[0].deliverability_updated.as_ref().unwrap().suppressed);
		assert_eq!(
			f.contacts(&email).await,
			vec![status(&f.org, "blocked", Some("mailbox_full"))]
		);

		// A plain deferral does nothing.
		let other = f.addr("deferred");
		assert!(
			f.process(&f.record("TransientFailure", &f.email, &other))
				.await
				.is_empty()
		);
		assert!(f.contacts(&other).await.is_empty());
	})
	.await;
}

#[tokio::test]
async fn tombstones_are_restored_with_their_consent() {
	with_fixture(|f| async move {
		let email = f.addr("tomb");
		f.insert_contact(&f.org, &email, "unsubscribed", true).await;
		let r = f.process(&f.record("Bounce", &f.email, &email)).await;
		assert!(
			r[0].auto_created.created,
			"a restore reports created, as in TS"
		);
		assert!(!r[0].deliverability_updated.as_ref().unwrap().suppressed);
		assert_eq!(
			f.contacts(&email).await,
			vec![status(&f.org, "unsubscribed", None)]
		);
	})
	.await;
}

#[tokio::test]
async fn only_the_proven_organization_is_touched() {
	with_fixture(|f| async move {
		// The same address is a subscribed contact of another organization.
		let email = f.addr("shared");
		f.insert_contact(&f.other_org, &email, "subscribed", false)
			.await;

		f.process(&f.record("Bounce", &f.email, &email)).await;
		assert_eq!(
			f.contacts(&email).await,
			vec![
				status(&f.org, "blocked", Some("hard_bounce")),
				status(&f.other_org, "subscribed", None),
			]
			.into_iter()
			.collect::<std::collections::BTreeSet<_>>()
			.into_iter()
			.collect::<Vec<_>>()
		);

		// Claims that contradict the email row: nothing happens.
		let victim = f.addr("victim");
		f.insert_contact(&f.other_org, &victim, "subscribed", false)
			.await;
		let forged = [
			json!({ "headers": { "X-Email-Log-ID": f.email, "X-Org-ID": f.other_org } }),
			json!({ "headers": { "X-Email-Log-ID": f.email }, "meta": { "X-Org-ID": f.other_org } }),
			json!({ "headers": { "X-Email-Log-ID": f.email, "X-Domain-ID": f.other_domain } }),
			json!({ "headers": { "X-Email-Log-ID": f.other_email, "X-Org-ID": f.org } }),
			json!({ "headers": { "X-Email-Log-ID": "eml_does_not_exist" } }),
			json!({ "headers": {} }),
		];
		for mut value in forged {
			value["type"] = json!("Bounce");
			value["recipient"] = json!(victim);
			assert!(
				f.process(&KumoRecord(value.clone())).await.is_empty(),
				"{value}"
			);
		}
		assert_eq!(
			f.contacts(&victim).await,
			vec![status(&f.other_org, "subscribed", None)]
		);
	})
	.await;
}

#[tokio::test]
async fn owner_comes_from_the_api_key_and_must_be_a_member() {
	with_fixture(|f| async move {
		let email = f.addr("viakey");
		let r = f.process(&f.record("Delivery", &f.key_email, &email)).await;
		assert!(r[0].auto_created.created);

		let stray = f.addr("stray");
		assert!(
			f.process(&f.record("Delivery", &f.stray_email, &stray))
				.await
				.is_empty()
		);
		assert!(f.contacts(&stray).await.is_empty());
	})
	.await;
}

#[tokio::test]
async fn resolves_by_kumo_id_and_falls_back_to_to_emails() {
	with_fixture(|f| async move {
		// No X-Email-Log-ID: the email is found by provider_message_id.
		let record = KumoRecord(json!({ "type": "Delivery", "id": format!("kumo_{}", f.email) }));
		let r = f.process(&record).await;
		let emails: Vec<&str> = r.iter().map(|r| r.auto_created.email.as_str()).collect();
		assert_eq!(emails, vec!["to.one@example.test", "two@example.test"]);
		assert!(r.iter().all(|r| r.auto_created.organization_id == f.org));
	})
	.await;
}

#[tokio::test]
async fn concurrent_records_for_one_address_create_one_contact() {
	with_fixture(|f| async move {
		let email = f.addr("race");
		let mut tasks = Vec::new();
		for i in 0..12 {
			let f = f.clone();
			let email = email.clone();
			tasks.push(tokio::spawn(async move {
				let kind = if i % 3 == 0 { "Bounce" } else { "Delivery" };
				f.process(&f.record(kind, &f.email, &email)).await
			}));
		}
		let mut created = 0;
		for task in tasks {
			let r = task.await.unwrap();
			assert_eq!(r.len(), 1);
			created += usize::from(r[0].auto_created.created);
		}
		assert_eq!(created, 1);
		assert_eq!(
			f.contacts(&email).await,
			vec![status(&f.org, "blocked", Some("hard_bounce"))]
		);
	})
	.await;
}

#[tokio::test]
async fn subscribes_on_the_ts_subject_and_publishes_events() {
	with_fixture(|f| async move {
		let Ok(client) = async_nats::connect(&f.nats_url).await else {
			eprintln!("skipping: NATS not reachable");
			return;
		};
		let bus = reloop_service::bus::Bus::new(&f.nats_url);
		let mut auto_created = client
			.subscribe(events::CONTACT_AUTO_CREATED)
			.await
			.unwrap();
		let mut updated = client
			.subscribe(events::CONTACT_DELIVERABILITY_UPDATED)
			.await
			.unwrap();
		client.flush().await.unwrap();

		let email = f.addr("wired");
		kumomta::handle(&f.db, &bus, &f.record("Feedback", &f.email, &email)).await;

		let mine = |payload: &Value| payload["email"] == json!(email);
		let next = async |sub: &mut async_nats::Subscriber| loop {
			let message = tokio::time::timeout(Duration::from_secs(5), sub.next())
				.await
				.expect("event not published")
				.unwrap();
			let payload: Value = serde_json::from_slice(&message.payload).unwrap();
			if mine(&payload) {
				return payload;
			}
		};
		let created = next(&mut auto_created).await;
		assert_eq!(created["organizationId"], json!(f.org));
		assert_eq!(created["created"], json!(true));
		let spam = next(&mut updated).await;
		assert_eq!(spam["deliverability"], json!("spam"));
		assert_eq!(spam["suppressed"], json!(true));
	})
	.await;
}

/// `spawn` listens on the TS subject and queue group. If the TS service is
/// running it may take the record instead (same queue group, same result),
/// so the test only waits for the contact to appear.
#[tokio::test]
async fn spawned_subscriber_handles_records_from_nats() {
	with_fixture(|f| async move {
		let Ok(client) = async_nats::connect(&f.nats_url).await else {
			eprintln!("skipping: NATS not reachable");
			return;
		};
		let Ok(state) = be_contacts::build_state(Arc::new(Config::from_env())) else {
			return;
		};
		let subscriber = be_contacts::subscribers::spawn(state);
		let email = f.addr("nats");
		let record = serde_json::to_vec(&f.record("Bounce", &f.email, &email).0).unwrap();
		let mut found = Vec::new();
		for _ in 0..50 {
			// Republished until handled (the subscription may not be up yet);
			// handling is idempotent.
			client
				.publish(events::KUMOMTA_EVENT, record.clone().into())
				.await
				.unwrap();
			client.flush().await.unwrap();
			tokio::time::sleep(Duration::from_millis(100)).await;
			found = f.contacts(&email).await;
			// Both writes commit together, so any row seen is final.
			if !found.is_empty() {
				break;
			}
		}
		subscriber.abort();
		assert_eq!(found, vec![status(&f.org, "blocked", Some("hard_bounce"))]);
	})
	.await;
}
