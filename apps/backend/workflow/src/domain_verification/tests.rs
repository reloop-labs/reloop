//! Domain verification against the local stack. Development `*.local.*`
//! names verify without DNS (`isLocal`), so the state machine is tested
//! offline; a `.invalid` name exercises the failure path.

use std::sync::Arc;

use reloop_service::{bus::Bus, jobs::RedisConnection};
use serde_json::{Value, json};

use super::{
	RequestOutcome, ReverificationRequested, VerifyQueue,
	dbl::{self, DblCategory, DblLookup, DblOutcome},
	dns::DnsVerifier,
	handler::{self, VerifyDeps, VerifyError, VerifyOutcome},
	job_data, run_job,
};
use crate::webhooks::{
	store::new_id,
	tests::{Fx, with_fx},
};

fn deps(fx: &Fx, production: bool) -> VerifyDeps {
	VerifyDeps {
		db: fx.deps.db.clone(),
		bus: Bus::new("nats://127.0.0.1:1"),
		dns: Arc::new(DnsVerifier::from_env(production)),
		dnsbl: reloop_dns::DnsResolver::dnsbl(None),
		dbl_zone: dbl::dbl_zone(None),
		production,
	}
}

async fn domain(fx: &Fx, org: &str, name: &str, sending: bool) -> String {
	let id = new_id("dom");
	sqlx::query(
		"INSERT INTO domain (id, domain, organization_id, user_id, status, is_sending_email_enabled, \
		 is_receiving_email_enabled, is_click_tracking_enabled, is_open_tracking_enabled) \
		 VALUES ($1, $2, $3, $4, 'pending', $5, false, false, false)",
	)
	.bind(&id)
	.bind(name)
	.bind(org)
	.bind(&fx.user)
	.bind(sending)
	.execute(fx.db())
	.await
	.unwrap();
	id
}

async fn record(
	fx: &Fx,
	org: &str,
	domain_id: &str,
	kind: &str,
	fqdn: &str,
	value: &str,
) -> String {
	let id = new_id("dns");
	sqlx::query(
		"INSERT INTO domain_dns_record (id, domain_id, organization_id, user_id, record_type, record_type_name, \
		 name, value, domain, fqdn, purpose) VALUES ($1, $2, $3, $4, 'TXT', $5::dns_record_type_name, $6, $7, $6, $6, 'sending')",
	)
	.bind(&id)
	.bind(domain_id)
	.bind(org)
	.bind(&fx.user)
	.bind(kind)
	.bind(fqdn)
	.bind(value)
	.execute(fx.db())
	.await
	.unwrap();
	id
}

async fn domain_row(fx: &Fx, id: &str) -> Value {
	let (row,): (Value,) = sqlx::query_as(
		"SELECT json_build_object('status', status::text, 'verified', system_verified, 'reason', verification_failed_reason, \
		 'deleted', deleted_at IS NOT NULL, 'records', (SELECT json_agg(r.status::text ORDER BY r.created_at) FROM domain_dns_record r \
		 WHERE r.domain_id = d.id AND r.deleted_at IS NULL)) FROM domain d WHERE id = $1",
	)
	.bind(id)
	.fetch_one(fx.db())
	.await
	.unwrap();
	row
}

#[tokio::test]
async fn local_domains_verify_and_take_ownership() {
	with_fx(|fx| async move {
		let name = format!("{}.local.reloop.sh", new_id("d").replace('_', "-"));
		let id = domain(&fx, &fx.org, &name, true).await;
		record(
			&fx,
			&fx.org,
			&id,
			"DKIM",
			&format!("rs._domainkey.{name}"),
			"v=DKIM1; k=rsa; p=AAA",
		)
		.await;
		record(
			&fx,
			&fx.org,
			&id,
			"SPF",
			&name,
			"v=spf1 include:_spf.reloop.sh ~all",
		)
		.await;
		record(
			&fx,
			&fx.org,
			&id,
			"DMARC",
			&format!("_dmarc.{name}"),
			"v=DMARC1; p=none",
		)
		.await;
		// The same name held by another organization, with a mailbox.
		let held = domain(&fx, &fx.other_org, &name.to_uppercase(), false).await;
		sqlx::query(
			"INSERT INTO mailbox (id, organization_id, domain_id, email) VALUES ($1, $2, $3, $4)",
		)
		.bind(new_id("mb"))
		.bind(&fx.other_org)
		.bind(&held)
		.bind(format!("a@{name}"))
		.execute(fx.db())
		.await
		.unwrap();

		let deps = deps(&fx, false);
		// Another organization can't run verification on this domain.
		assert_eq!(
			handler::process(&deps, &id, &fx.other_org, true, false)
				.await
				.unwrap(),
			VerifyOutcome::DomainNotFound
		);
		let outcome = handler::process(&deps, &id, &fx.org, true, false)
			.await
			.unwrap();
		assert_eq!(
			outcome,
			VerifyOutcome::Verified {
				transitioned: true,
				removed_from_other_orgs: 1
			}
		);
		let row = domain_row(&fx, &id).await;
		assert_eq!(row["status"], "active");
		assert_eq!(row["verified"], true);
		assert_eq!(row["records"], json!(["active", "active", "active"]));
		assert_eq!(domain_row(&fx, &held).await["deleted"], true);
		let mailbox: String =
			sqlx::query_scalar("SELECT status::text FROM mailbox WHERE domain_id = $1")
				.bind(&held)
				.fetch_one(fx.db())
				.await
				.unwrap();
		assert_eq!(mailbox, "disabled");

		// A re-check is not a transition.
		let again = handler::process(&deps, &id, &fx.org, false, false)
			.await
			.unwrap();
		assert_eq!(
			again,
			VerifyOutcome::Verified {
				transitioned: false,
				removed_from_other_orgs: 0
			}
		);
	})
	.await;
}

#[tokio::test]
async fn missing_required_records_fail_at_once() {
	with_fx(|fx| async move {
		let name = format!("{}.local.reloop.sh", new_id("d").replace('_', "-"));
		let id = domain(&fx, &fx.org, &name, true).await;
		let deps = deps(&fx, false);
		assert_eq!(
			handler::process(&deps, &id, &fx.org, true, false)
				.await
				.unwrap(),
			VerifyOutcome::MissingRecord("DKIM".into())
		);
		assert_eq!(
			domain_row(&fx, &id).await["reason"],
			"Missing mandatory DKIM record"
		);
		record(
			&fx,
			&fx.org,
			&id,
			"DKIM",
			&format!("rs._domainkey.{name}"),
			"v=DKIM1; p=AAA",
		)
		.await;
		assert_eq!(
			handler::process(&deps, &id, &fx.org, true, false)
				.await
				.unwrap(),
			VerifyOutcome::MissingRecord("SPF, DMARC".into())
		);
		assert_eq!(
			domain_row(&fx, &id).await["reason"],
			"Missing required records when sending is enabled: SPF, DMARC"
		);
	})
	.await;
}

#[tokio::test]
async fn failing_checks_retry_then_fail_on_the_last_attempt() {
	with_fx(|fx| async move {
		// `.invalid` never resolves (RFC 6761); offline, lookups fail. Either
		// way the check does not pass.
		let name = format!("{}.example.invalid", new_id("d").replace('_', "-"));
		let id = domain(&fx, &fx.org, &name, false).await;
		record(&fx, &fx.org, &id, "DKIM", &format!("rs._domainkey.{name}"), "v=DKIM1; p=AAA").await;
		let deps = deps(&fx, true);
		let error = handler::process(&deps, &id, &fx.org, false, false).await.unwrap_err();
		assert!(
			matches!(&error, VerifyError::Retry { why, .. } if why == "Your DKIM record is missing or incorrect"),
			"{error:?}"
		);
		// Not the last attempt: the record keeps its status.
		assert_eq!(domain_row(&fx, &id).await["records"], json!(["pending"]));
		let outcome = handler::process(&deps, &id, &fx.org, false, true).await.unwrap();
		assert_eq!(outcome, VerifyOutcome::Failed("Your DKIM record is missing or incorrect".into()));
		let row = domain_row(&fx, &id).await;
		assert_eq!(row["status"], "failed");
		assert_eq!(row["records"], json!(["failed"]));
	})
	.await;
}

#[tokio::test]
async fn dbl_blocks_and_lifts_only_its_own_block() {
	with_fx(|fx| async move {
		let id = domain(&fx, &fx.org, "dbl.example.test", true).await;
		let listed = DblLookup::Listed {
			name: "dbl.example.test".into(),
			categories: vec![DblCategory::Phish],
		};
		assert_eq!(dbl::apply(fx.db(), &id, &listed).await, DblOutcome::Blocked);
		assert_eq!(
			dbl::apply(fx.db(), &id, &listed).await,
			DblOutcome::Unchanged
		);
		assert_eq!(
			dbl::apply(fx.db(), &id, &DblLookup::Error("x".into())).await,
			DblOutcome::LookupFailed
		);
		assert_eq!(
			dbl::apply(fx.db(), &id, &DblLookup::Clean).await,
			DblOutcome::Unblocked
		);
		// An admin block stays.
		sqlx::query(
			"UPDATE domain SET sending_blocked_at = now(), sending_blocked_source = 'admin' WHERE id = $1",
		)
		.bind(&id)
		.execute(fx.db())
		.await
		.unwrap();
		assert_eq!(
			dbl::apply(fx.db(), &id, &listed).await,
			DblOutcome::Unchanged
		);
		assert_eq!(
			dbl::apply(fx.db(), &id, &DblLookup::Clean).await,
			DblOutcome::Unchanged
		);
		let source: Option<String> =
			sqlx::query_scalar("SELECT sending_blocked_source FROM domain WHERE id = $1")
				.bind(&id)
				.fetch_one(fx.db())
				.await
				.unwrap();
		assert_eq!(source.as_deref(), Some("admin"));
	})
	.await;
}

#[tokio::test]
async fn reverification_requests_queue_and_replace_the_job() {
	with_fx(|fx| async move {
		let prefix = format!("wfrsverify{}", cuid2::create_id());
		let redis_url = std::env::var("REDIS_URL")
			.unwrap_or_else(|_| "redis://:reloop123@localhost:6379".into());
		let queue = VerifyQueue::new(RedisConnection::new(redis_url.clone()), &prefix);
		let request = ReverificationRequested {
			domain_id: "dom_x".into(),
			organization_id: fx.org.clone(),
			domain: Some("x.test".into()),
		};
		let first = queue.request(&request).await;
		let second = queue.request(&request).await;
		let client = redis::Client::open(redis_url).unwrap();
		let mut conn = client.get_multiplexed_async_connection().await.unwrap();
		let job: std::collections::HashMap<String, String> = redis::cmd("HGETALL")
			.arg(format!("{prefix}:workflow-queue:verify-domain-dom_x"))
			.query_async(&mut conn)
			.await
			.unwrap();
		let keys: Vec<String> = redis::cmd("KEYS")
			.arg(format!("{prefix}:*"))
			.query_async(&mut conn)
			.await
			.unwrap_or_default();
		if !keys.is_empty() {
			let _: Result<(), _> = redis::cmd("DEL").arg(keys).query_async(&mut conn).await;
		}
		assert_eq!(first.unwrap(), RequestOutcome::Queued);
		assert_eq!(second.unwrap(), RequestOutcome::Replaced);
		assert_eq!(job.get("name").map(String::as_str), Some("verify-domain"));
		let data: Value = serde_json::from_str(&job["data"]).unwrap();
		assert_eq!(data, job_data("dom_x", &fx.org, "x.test"));
		let opts: Value = serde_json::from_str(&job["opts"]).unwrap();
		assert_eq!(opts["attempts"], 37);
		assert_eq!(opts["backoff"]["type"], "domain-verify");
		assert_eq!(job.get("delay").map(String::as_str), Some("5000"));
	})
	.await;
}

#[tokio::test]
async fn other_workflow_queue_jobs_are_dropped() {
	with_fx(|fx| async move {
		let deps = deps(&fx, false);
		let legacy = json!({"workflowId": "x", "organizationId": fx.org, "type": "deliver-webhook", "payload": {}});
		assert!(run_job(&deps, &legacy, 0, Some(3)).await.is_ok());
		// A verify job for a domain that isn't the org's completes quietly.
		let job = job_data("dom_missing", &fx.org, "x.test");
		assert!(run_job(&deps, &job, 0, Some(3)).await.is_ok());
	})
	.await;
}
