//! The engine against the local Postgres (and Redis / bun for the queue
//! tests): the port of `engine.integration.test.ts` plus concurrency,
//! cross-organization isolation, re-entry and Node↔Rust queue sharing.
//! Each test gets its own organization and user and deletes them afterwards
//! (everything else cascades), even when it panics. Without a reachable
//! database the tests print a note and pass.

use std::{
	collections::VecDeque,
	future::Future,
	path::PathBuf,
	process::Command,
	sync::{Arc, Mutex},
	time::Duration,
};

use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

use super::{
	enroll::{self, AutomationRef, EnrollContext, EnrollOutcome, SkipReason},
	executor::{self, BoxFuture, Deps, Enqueue, ExecuteError, Mailer, SendRequest, SendResult},
	limits::{
		MAX_SENDS_PER_CONTACT_PER_AUTOMATION, MAX_STEPS_PER_ENROLLMENT, STALE_RUNNING_STEP,
		StepError, send_idempotency_key,
	},
	queue::{self, AutomationJobData, AutomationQueue, EnqueueStep, JobState},
	store, subscribers, sweeper, worker,
};

// ---------------------------------------------------------------- fakes

#[derive(Default)]
struct FakeMailer {
	sends: Mutex<Vec<SendRequest>>,
	delay: Duration,
	/// Results to return in order; `Ok(email_log_id: None)` once empty.
	results: Mutex<VecDeque<Result<SendResult, StepError>>>,
}

impl FakeMailer {
	fn slow(delay: Duration) -> Self {
		Self {
			delay,
			..Self::default()
		}
	}

	fn failing(errors: Vec<StepError>) -> Self {
		Self {
			results: Mutex::new(errors.into_iter().map(Err).collect()),
			..Self::default()
		}
	}

	fn sends(&self) -> Vec<SendRequest> {
		self.sends.lock().unwrap().clone()
	}
}

impl Mailer for FakeMailer {
	fn send<'a>(
		&'a self,
		_db: &'a PgPool,
		req: &'a SendRequest,
	) -> BoxFuture<'a, Result<SendResult, StepError>> {
		Box::pin(async move {
			self.sends.lock().unwrap().push(req.clone());
			if !self.delay.is_zero() {
				tokio::time::sleep(self.delay).await;
			}
			self.results
				.lock()
				.unwrap()
				.pop_front()
				.unwrap_or(Ok(SendResult::default()))
		})
	}
}

#[derive(Default)]
struct FakeEnqueue {
	queued: Mutex<Vec<EnqueueStep>>,
	fail: bool,
}

impl FakeEnqueue {
	fn failing() -> Self {
		Self {
			fail: true,
			..Self::default()
		}
	}

	fn queued(&self) -> Vec<EnqueueStep> {
		self.queued.lock().unwrap().clone()
	}
}

impl Enqueue for FakeEnqueue {
	fn enqueue<'a>(&'a self, step: &'a EnqueueStep) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(async move {
			if self.fail {
				anyhow::bail!("redis down");
			}
			self.queued.lock().unwrap().push(step.clone());
			Ok(())
		})
	}
}

fn deps(mailer: &Arc<FakeMailer>, enqueue: &Arc<FakeEnqueue>) -> Deps {
	Deps {
		mailer: mailer.clone(),
		enqueue: enqueue.clone(),
	}
}

// ------------------------------------------------------------- fixtures

async fn pool() -> Option<PgPool> {
	let url = reloop_service::config::env_or(
		"PG_URL",
		"postgresql://reloop:reloop123@localhost:5432/reloop",
	);
	let pool = PgPoolOptions::new()
		.max_connections(20)
		.acquire_timeout(Duration::from_secs(3))
		.connect(&url)
		.await
		.ok()?;
	sqlx::query("SELECT 1 FROM automation_step_run LIMIT 1")
		.execute(&pool)
		.await
		.ok()?;
	Some(pool)
}

#[derive(Clone)]
struct Org {
	db: PgPool,
	id: String,
	user: String,
}

/// Runs `test` with a fresh organization and always cleans up.
async fn with_org<F, Fut>(test: F)
where
	F: FnOnce(Org) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(db) = pool().await else {
		eprintln!("skipping: local Postgres not reachable");
		return;
	};
	let org = Org::create(db).await;
	let task = org.clone();
	let outcome = tokio::spawn(async move { test(task).await }).await;
	org.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

/// Two organizations (for isolation tests).
async fn with_orgs<F, Fut>(test: F)
where
	F: FnOnce(Org, Org) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	with_org(|a| async move {
		let b = Org::create(a.db.clone()).await;
		let task = b.clone();
		let outcome = tokio::spawn(test(a, task)).await;
		b.cleanup().await;
		if let Err(error) = outcome {
			std::panic::resume_unwind(error.into_panic());
		}
	})
	.await;
}

fn suffix() -> String {
	cuid2::create_id()
}

impl Org {
	async fn create(db: PgPool) -> Self {
		let s = suffix();
		let id = format!("org_test_{s}");
		let user = format!("user_test_{s}");
		sqlx::query("INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Workflow test', $2)")
			.bind(&user)
			.bind(format!("workflow-rs-test-{s}@example.test"))
			.execute(&db)
			.await
			.unwrap();
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Workflow test', $2, now())",
		)
		.bind(&id)
		.bind(format!("workflow-rs-test-{s}"))
		.execute(&db)
		.await
		.unwrap();
		Self { db, id, user }
	}

	async fn cleanup(&self) {
		let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
			.bind(&self.id)
			.execute(&self.db)
			.await;
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.db)
			.await;
	}

	async fn contact(&self) -> String {
		let id = format!("ct_{}", suffix());
		sqlx::query(
			"INSERT INTO contact (id, organization_id, user_id, email) VALUES ($1, $2, $3, $4)",
		)
		.bind(&id)
		.bind(&self.id)
		.bind(&self.user)
		.bind(format!("contact-{}@example.test", suffix()))
		.execute(&self.db)
		.await
		.unwrap();
		id
	}

	/// An active automation published with `graph`, and one contact.
	async fn automation(&self, graph: Value, reentry: &str) -> Auto {
		let id = format!("auto_{}", suffix());
		let version_id = format!("autov_{}", suffix());
		sqlx::query(
			"INSERT INTO automation (id, organization_id, user_id, name, status, graph, trigger_event, reentry)
			 VALUES ($1, $2, $3, 'Test', 'active', $4, 'trigger.test', $5::automation_reentry)",
		)
		.bind(&id)
		.bind(&self.id)
		.bind(&self.user)
		.bind(&graph)
		.bind(reentry)
		.execute(&self.db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO automation_version (id, automation_id, version, trigger_event, graph, created_by_user_id)
			 VALUES ($1, $2, 1, 'trigger.test', $3, $4)",
		)
		.bind(&version_id)
		.bind(&id)
		.bind(&graph)
		.bind(&self.user)
		.execute(&self.db)
		.await
		.unwrap();
		sqlx::query("UPDATE automation SET active_version_id = $2 WHERE id = $1")
			.bind(&id)
			.bind(&version_id)
			.execute(&self.db)
			.await
			.unwrap();
		Auto {
			id,
			version_id,
			contact_id: self.contact().await,
			reentry: reentry.to_string(),
			organization_id: self.id.clone(),
		}
	}

	/// An active enrollment with one pending step run on `node_id`.
	async fn run(&self, auto: &Auto, node_id: &str, node_type: &str) -> Run {
		let enrollment_id = store::new_enrollment_id();
		sqlx::query(
			"INSERT INTO automation_enrollment (id, organization_id, automation_id, version_id, contact_id, status, current_node_id)
			 VALUES ($1, $2, $3, $4, $5, 'active', $6)",
		)
		.bind(&enrollment_id)
		.bind(&self.id)
		.bind(&auto.id)
		.bind(&auto.version_id)
		.bind(&auto.contact_id)
		.bind(node_id)
		.execute(&self.db)
		.await
		.unwrap();
		let step_run_id = store::insert_step_run(
			&self.db,
			&enrollment_id,
			&self.id,
			node_id,
			node_type,
			store::now(),
		)
		.await
		.unwrap();
		Run {
			enrollment_id,
			step_run_id,
			organization_id: self.id.clone(),
		}
	}
}

struct Auto {
	id: String,
	version_id: String,
	contact_id: String,
	reentry: String,
	organization_id: String,
}

impl Auto {
	fn as_ref(&self) -> AutomationRef<'_> {
		AutomationRef {
			id: &self.id,
			organization_id: &self.organization_id,
			active_version_id: Some(&self.version_id),
			reentry: &self.reentry,
		}
	}
}

struct Run {
	enrollment_id: String,
	step_run_id: String,
	organization_id: String,
}

impl Run {
	fn job(&self) -> AutomationJobData {
		AutomationJobData {
			kind: queue::JOB_RUN_STEP.into(),
			enrollment_id: self.enrollment_id.clone(),
			step_run_id: self.step_run_id.clone(),
			organization_id: self.organization_id.clone(),
		}
	}
}

fn node(id: &str, kind: &str, data: Value) -> Value {
	json!({"id": id, "type": kind, "position": {"x": 0, "y": 0}, "data": data})
}

fn edge(id: &str, source: &str, target: &str) -> Value {
	json!({"id": id, "source": source, "target": target})
}

/// `SEND_GRAPH`: trigger → send → 1 day delay.
fn send_graph() -> Value {
	json!({
		"nodes": [
			node("trigger", "trigger", json!({"eventKey": "trigger.test"})),
			node("send-1", "send_email", json!({"to": "{{contact.email}}", "from": "a@example.test", "subject": "Hi"})),
			node("wait", "delay", json!({"amount": 1, "unit": "days"})),
		],
		"edges": [edge("e1", "trigger", "send-1"), edge("e2", "send-1", "wait")]
	})
}

#[derive(Debug, sqlx::FromRow)]
struct StepRow {
	id: String,
	node_id: String,
	status: String,
	error: Option<String>,
	scheduled_for: chrono::NaiveDateTime,
}

async fn steps_of(db: &PgPool, enrollment_id: &str) -> Vec<StepRow> {
	sqlx::query_as(
		"SELECT id, node_id, status::text AS status, error, scheduled_for FROM automation_step_run
		 WHERE enrollment_id = $1 ORDER BY created_at, id",
	)
	.bind(enrollment_id)
	.fetch_all(db)
	.await
	.unwrap()
}

async fn enrollment_status(db: &PgPool, id: &str) -> String {
	let (status,): (String,) =
		sqlx::query_as("SELECT status::text FROM automation_enrollment WHERE id = $1")
			.bind(id)
			.fetch_one(db)
			.await
			.unwrap();
	status
}

async fn bulk_steps(db: &PgPool, run: &Run, n: i64, node_id: &str, node_type: &str) {
	sqlx::query(
		"INSERT INTO automation_step_run (id, enrollment_id, organization_id, node_id, node_type, status, finished_at)
		 SELECT 'astep_bulk_' || g || '_' || $5, $1, $2, $3, $4, 'completed', now() AT TIME ZONE 'UTC'
		 FROM generate_series(1, $6) g",
	)
	.bind(&run.enrollment_id)
	.bind(&run.organization_id)
	.bind(node_id)
	.bind(node_type)
	.bind(suffix())
	.bind(n)
	.execute(db)
	.await
	.unwrap();
}

// ------------------------------------------- engine.integration.test.ts

#[tokio::test]
async fn racing_executors_send_the_email_once() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let mailer = Arc::new(FakeMailer::slow(Duration::from_millis(50)));
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		let job = run.job();

		// Eight workers (any mix of TS and Rust) racing on one step run.
		let mut tasks = Vec::new();
		for _ in 0..8 {
			let (db, deps, job) = (org.db.clone(), deps.clone(), job.clone());
			tasks.push(tokio::spawn(async move {
				executor::execute_step(&db, &deps, &job, false).await
			}));
		}
		for task in tasks {
			task.await.unwrap().unwrap();
		}

		let sends = mailer.sends();
		assert_eq!(sends.len(), 1);
		assert_eq!(
			sends[0].idempotency_key,
			send_idempotency_key(&run.enrollment_id, &run.step_run_id)
		);
		// The send step plus exactly one successor, queued once with its delay.
		let steps = steps_of(&org.db, &run.enrollment_id).await;
		assert_eq!(steps.len(), 2);
		assert_eq!(steps[0].status, "completed");
		assert_eq!(steps[1].node_id, "wait");
		let queued = enqueue.queued();
		assert_eq!(queued.len(), 1);
		assert_eq!(queued[0].step_run_id, steps[1].id);
		assert_eq!(queued[0].delay, Duration::from_secs(86_400));
		let wait = steps[1].scheduled_for - store::now();
		assert!(wait > chrono::Duration::hours(23), "scheduled {wait}");
	})
	.await;
}

#[tokio::test]
async fn a_lost_enqueue_leaves_a_pending_step_the_sweeper_requeues() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let mailer = Arc::new(FakeMailer::default());
		let failing = Arc::new(FakeEnqueue::failing());

		// Doesn't fail: the next step is committed, only the timer is lost.
		executor::execute_step(&org.db, &deps(&mailer, &failing), &run.job(), false)
			.await
			.unwrap();
		let steps = steps_of(&org.db, &run.enrollment_id).await;
		let next = steps.iter().find(|s| s.node_id == "wait").unwrap();
		assert_eq!(next.status, "pending");
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"active"
		);

		// Not due yet: nothing queued.
		let enqueue = FakeEnqueue::default();
		sweeper::sweep(&org.db, &enqueue, store::now(), Some(&org.id))
			.await
			.unwrap();
		assert!(enqueue.queued().is_empty());

		// Once due (the delay is 1 day), the sweeper queues it.
		let later = store::now() + chrono::Duration::days(2);
		let result = sweeper::sweep(&org.db, &enqueue, later, Some(&org.id))
			.await
			.unwrap();
		assert_eq!(result.queued, 1);
		assert_eq!(enqueue.queued()[0].step_run_id, next.id);
		assert_eq!(enqueue.queued()[0].delay, Duration::ZERO);
	})
	.await;
}

#[tokio::test]
async fn the_sweeper_reopens_a_step_orphaned_in_running() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let stale = store::now()
			- chrono::Duration::from_std(STALE_RUNNING_STEP).unwrap()
			- chrono::Duration::minutes(1);
		sqlx::query(
			"UPDATE automation_step_run SET status = 'running', started_at = $2 WHERE id = $1",
		)
		.bind(&run.step_run_id)
		.bind(stale)
		.execute(&org.db)
		.await
		.unwrap();

		let enqueue = FakeEnqueue::default();
		let later = store::now() + chrono::Duration::minutes(5);
		let result = sweeper::sweep(&org.db, &enqueue, later, Some(&org.id))
			.await
			.unwrap();
		assert!(result.reset >= 1);
		assert!(
			enqueue
				.queued()
				.iter()
				.any(|e| e.step_run_id == run.step_run_id)
		);

		// And it runs to completion afterwards.
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		executor::execute_step(&org.db, &deps(&mailer, &enqueue), &run.job(), false)
			.await
			.unwrap();
		assert_eq!(mailer.sends().len(), 1);
		let steps = steps_of(&org.db, &run.enrollment_id).await;
		// The retry cleared the sweeper's note.
		assert_eq!(steps[0].error, None);
	})
	.await;
}

#[tokio::test]
async fn a_recent_running_step_is_not_reopened() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let claim = store::claim(&org.db, &run.step_run_id, &run.enrollment_id)
			.await
			.unwrap();
		assert!(claim.is_some());
		let enqueue = FakeEnqueue::default();
		let result = sweeper::sweep(&org.db, &enqueue, store::now(), Some(&org.id))
			.await
			.unwrap();
		assert_eq!(result.reset, 0);
		assert_eq!(
			steps_of(&org.db, &run.enrollment_id).await[0].status,
			"running"
		);
	})
	.await;
}

#[tokio::test]
async fn enrollment_survives_a_redis_outage() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let mailer = Arc::new(FakeMailer::default());
		let failing = Arc::new(FakeEnqueue::failing());
		let outcome = enroll::enroll_contact(
			&org.db,
			&deps(&mailer, &failing),
			auto.as_ref(),
			&auto.contact_id,
			None,
		)
		.await
		.unwrap();
		let EnrollOutcome::Enrolled { enrollment_id, .. } = outcome else {
			panic!("not enrolled: {outcome:?}");
		};
		let steps = steps_of(&org.db, &enrollment_id).await;
		assert_eq!(
			steps.iter().map(|s| s.status.as_str()).collect::<Vec<_>>(),
			["pending"]
		);
		// `context ?? {}` without a trigger payload.
		let (context,): (Value,) =
			sqlx::query_as("SELECT context FROM automation_enrollment WHERE id = $1")
				.bind(&enrollment_id)
				.fetch_one(&org.db)
				.await
				.unwrap();
		assert_eq!(context, json!({}));
	})
	.await;
}

#[tokio::test]
async fn a_looping_published_graph_stops_at_the_step_cap() {
	with_org(|org| async move {
		// Built directly in the DB: validation refuses this graph, but a
		// version published before the fix may still hold one.
		let looping = json!({
			"nodes": [
				node("trigger", "trigger", json!({})),
				node("a", "delay", json!({"amount": 0, "unit": "minutes"})),
				node("b", "delay", json!({"amount": 0, "unit": "minutes"})),
			],
			"edges": [edge("e0", "trigger", "a"), edge("e1", "a", "b"), edge("e2", "b", "a")]
		});
		let auto = org.automation(looping, "once").await;
		let run = org.run(&auto, "a", "delay").await;
		bulk_steps(&org.db, &run, MAX_STEPS_PER_ENROLLMENT - 1, "b", "delay").await;

		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		executor::execute_step(&org.db, &deps(&mailer, &enqueue), &run.job(), false)
			.await
			.unwrap();
		assert!(enqueue.queued().is_empty());
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"failed"
		);
		assert_eq!(
			steps_of(&org.db, &run.enrollment_id).await.len() as i64,
			MAX_STEPS_PER_ENROLLMENT
		);
	})
	.await;
}

#[tokio::test]
async fn a_loop_of_zero_delays_runs_until_the_cap_and_never_further() {
	with_org(|org| async move {
		let looping = json!({
			"nodes": [
				node("trigger", "trigger", json!({})),
				node("a", "delay", json!({"amount": 0, "unit": "minutes"})),
				node("b", "delay", json!({"amount": 0, "unit": "minutes"})),
			],
			"edges": [edge("e0", "trigger", "a"), edge("e1", "a", "b"), edge("e2", "b", "a")]
		});
		let auto = org.automation(looping, "once").await;
		let run = org.run(&auto, "a", "delay").await;
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		// Drive the queue by hand until it runs dry.
		let mut job = run.job();
		let mut runs = 0;
		loop {
			executor::execute_step(&org.db, &deps, &job, false)
				.await
				.unwrap();
			runs += 1;
			let Some(next) = enqueue.queued.lock().unwrap().pop() else {
				break;
			};
			job.step_run_id = next.step_run_id;
			assert!(runs <= MAX_STEPS_PER_ENROLLMENT, "ran past the cap");
		}
		assert_eq!(runs, MAX_STEPS_PER_ENROLLMENT);
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"failed"
		);
	})
	.await;
}

#[tokio::test]
async fn stops_mailing_a_contact_past_the_daily_cap() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "parallel").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		bulk_steps(
			&org.db,
			&run,
			MAX_SENDS_PER_CONTACT_PER_AUTOMATION,
			"send-1",
			"send_email",
		)
		.await;

		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		executor::execute_step(&org.db, &deps(&mailer, &enqueue), &run.job(), false)
			.await
			.unwrap();
		assert!(mailer.sends().is_empty());
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"failed"
		);
		let step = steps_of(&org.db, &run.enrollment_id)
			.await
			.into_iter()
			.find(|s| s.id == run.step_run_id)
			.unwrap();
		assert_eq!(step.status, "failed");
		assert!(
			step.error
				.unwrap()
				.contains("50 emails in the last 24 hours")
		);
	})
	.await;
}

// ------------------------------------------------------ failures, retry

#[tokio::test]
async fn a_retryable_failure_hands_the_step_back_then_fails_on_the_last_attempt() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let mailer = Arc::new(FakeMailer::failing(vec![
			StepError::retryable("Couldn’t reach the mail service."),
			StepError::retryable("Couldn’t reach the mail service."),
		]));
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);

		let first = executor::execute_step(&org.db, &deps, &run.job(), false).await;
		assert!(matches!(first, Err(ExecuteError::Step(ref e)) if e.retryable));
		let step = &steps_of(&org.db, &run.enrollment_id).await[0];
		assert_eq!(step.status, "pending");
		assert_eq!(
			step.error.as_deref(),
			Some("Couldn’t reach the mail service. Trying again shortly.")
		);

		executor::execute_step(&org.db, &deps, &run.job(), true)
			.await
			.unwrap();
		assert_eq!(
			steps_of(&org.db, &run.enrollment_id).await[0].status,
			"failed"
		);
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"failed"
		);
		// Both attempts used the same key, so mail would have replayed.
		let keys: Vec<_> = mailer
			.sends()
			.into_iter()
			.map(|s| s.idempotency_key)
			.collect();
		assert_eq!(keys.len(), 2);
		assert_eq!(keys[0], keys[1]);
	})
	.await;
}

#[tokio::test]
async fn a_final_rejection_fails_the_run_without_retrying() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let mailer = Arc::new(FakeMailer::failing(vec![StepError::fatal(
			"Domain not verified",
		)]));
		let enqueue = Arc::new(FakeEnqueue::default());
		executor::execute_step(&org.db, &deps(&mailer, &enqueue), &run.job(), false)
			.await
			.unwrap();
		let step = &steps_of(&org.db, &run.enrollment_id).await[0];
		assert_eq!(
			(step.status.as_str(), step.error.as_deref()),
			("failed", Some("Domain not verified"))
		);
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"failed"
		);
	})
	.await;
}

#[tokio::test]
async fn paused_automation_cancels_its_run_and_unsendable_contacts_end_it() {
	with_org(|org| async move {
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);

		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		sqlx::query("UPDATE automation SET status = 'paused' WHERE id = $1")
			.bind(&auto.id)
			.execute(&org.db)
			.await
			.unwrap();
		executor::execute_step(&org.db, &deps, &run.job(), false)
			.await
			.unwrap();
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"cancelled"
		);
		let step = &steps_of(&org.db, &run.enrollment_id).await[0];
		assert_eq!(
			(step.status.as_str(), step.error.as_deref()),
			("skipped", Some("Automation paused"))
		);

		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		sqlx::query("UPDATE contact SET status = 'unsubscribed' WHERE id = $1")
			.bind(&auto.contact_id)
			.execute(&org.db)
			.await
			.unwrap();
		executor::execute_step(&org.db, &deps, &run.job(), false)
			.await
			.unwrap();
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"cancelled"
		);
		assert!(mailer.sends().is_empty());

		// A step of a cancelled run skips itself and changes nothing else.
		let auto = org.automation(send_graph(), "once").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		assert!(
			store::cancel_enrollment(&org.db, &org.id, &run.enrollment_id)
				.await
				.unwrap()
		);
		executor::execute_step(&org.db, &deps, &run.job(), false)
			.await
			.unwrap();
		let step = &steps_of(&org.db, &run.enrollment_id).await[0];
		assert_eq!(
			(step.status.as_str(), step.error.as_deref()),
			("skipped", Some("Enrollment is cancelled"))
		);
		assert!(mailer.sends().is_empty());
	})
	.await;
}

#[tokio::test]
async fn condition_steps_follow_the_matching_branch() {
	with_org(|org| async move {
		let graph = json!({
			"nodes": [
				node("trigger", "trigger", json!({"eventKey": "trigger.test"})),
				node("c", "condition", json!({"type": "and", "rules": [
					{"type": "rule", "field": "trigger.plan", "operator": "eq", "value": "PRO"},
					{"type": "rule", "field": "contact.tier", "operator": "exists"}
				]})),
				node("yes", "send_email", json!({"from": "a@example.test", "subject": "Yes"})),
				node("no", "send_email", json!({"from": "a@example.test", "subject": "No"})),
			],
			"edges": [
				edge("e0", "trigger", "c"),
				{"id": "e1", "source": "c", "target": "yes", "sourceHandle": "yes"},
				{"id": "e2", "source": "c", "target": "no", "sourceHandle": "no"}
			]
		});
		let auto = org.automation(graph, "parallel").await;
		let (property_id, value_id) = (format!("cprop_{}", suffix()), format!("cpv_{}", suffix()));
		sqlx::query(
			"INSERT INTO contact_property (id, property_name, property_type, organization_id, user_id)
			 VALUES ($1, 'tier', 'string', $2, $3)",
		)
		.bind(&property_id)
		.bind(&org.id)
		.bind(&org.user)
		.execute(&org.db)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO contact_property_value (id, contact_id, property_id, value, organization_id, user_id)
			 VALUES ($1, $2, $3, 'gold', $4, $5)",
		)
		.bind(&value_id)
		.bind(&auto.contact_id)
		.bind(&property_id)
		.bind(&org.id)
		.bind(&org.user)
		.execute(&org.db)
		.await
		.unwrap();

		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		for (plan, expected) in [("pro", "yes"), ("free", "no")] {
			let mut properties = serde_json::Map::new();
			properties.insert("plan".into(), json!(plan));
			let outcome = enroll::enroll_contact(
				&org.db,
				&deps,
				auto.as_ref(),
				&auto.contact_id,
				Some(EnrollContext {
					event_key: Some("trigger.test".into()),
					properties,
				}),
			)
			.await
			.unwrap();
			let EnrollOutcome::Enrolled { enrollment_id, step_run_id, .. } = outcome else {
				panic!("{outcome:?}");
			};
			let job = AutomationJobData {
				kind: queue::JOB_RUN_STEP.into(),
				enrollment_id: enrollment_id.clone(),
				step_run_id,
				organization_id: org.id.clone(),
			};
			executor::execute_step(&org.db, &deps, &job, false).await.unwrap();
			let steps = steps_of(&org.db, &enrollment_id).await;
			assert_eq!(steps[1].node_id, expected, "plan {plan}");
		}
	})
	.await;
}

// --------------------------------------------------------- re-entry

async fn enroll_auto(db: &PgPool, deps: &Deps, auto: &Auto) -> EnrollOutcome {
	enroll::enroll_contact(db, deps, auto.as_ref(), &auto.contact_id, None)
		.await
		.unwrap()
}

#[tokio::test]
async fn reentry_once_restart_and_parallel() {
	with_org(|org| async move {
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		// once: concurrent enrolls start one run.
		let once = org.automation(send_graph(), "once").await;
		let outcomes =
			futures_util::future::join_all((0..6).map(|_| enroll_auto(&org.db, &deps, &once)))
				.await;
		let started = outcomes
			.iter()
			.filter(|o| matches!(o, EnrollOutcome::Enrolled { .. }))
			.count();
		assert_eq!(started, 1);
		assert!(outcomes.iter().any(|o| matches!(
			o,
			EnrollOutcome::Skipped {
				reason: SkipReason::AlreadyEnrolled,
				existing_enrollment_id: Some(_)
			}
		)));

		// restart: the new run replaces the old one.
		let restart = org.automation(send_graph(), "restart").await;
		let EnrollOutcome::Enrolled {
			enrollment_id: first,
			..
		} = enroll_auto(&org.db, &deps, &restart).await
		else {
			panic!()
		};
		let EnrollOutcome::Enrolled {
			enrollment_id: second,
			..
		} = enroll_auto(&org.db, &deps, &restart).await
		else {
			panic!()
		};
		assert_eq!(enrollment_status(&org.db, &first).await, "cancelled");
		assert_eq!(enrollment_status(&org.db, &second).await, "active");
		let (replaced_by,): (Option<String>,) = sqlx::query_as(
			"SELECT replaced_by_enrollment_id FROM automation_enrollment WHERE id = $1",
		)
		.bind(&first)
		.fetch_one(&org.db)
		.await
		.unwrap();
		assert_eq!(replaced_by.as_deref(), Some(second.as_str()));

		// parallel: both stay active.
		let parallel = org.automation(send_graph(), "parallel").await;
		let a = enroll_auto(&org.db, &deps, &parallel).await;
		let b = enroll_auto(&org.db, &deps, &parallel).await;
		for outcome in [a, b] {
			let EnrollOutcome::Enrolled { enrollment_id, .. } = outcome else {
				panic!()
			};
			assert_eq!(enrollment_status(&org.db, &enrollment_id).await, "active");
		}
	})
	.await;
}

#[tokio::test]
async fn enroll_refuses_bad_first_delays_and_empty_graphs_without_writing() {
	with_org(|org| async move {
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		let huge = json!({
			"nodes": [
				node("trigger", "trigger", json!({})),
				node("d", "delay", json!({"amount": 400, "unit": "days"})),
			],
			"edges": [edge("e0", "trigger", "d")]
		});
		let auto = org.automation(huge, "once").await;
		let error = enroll::enroll_contact(&org.db, &deps, auto.as_ref(), &auto.contact_id, None)
			.await
			.unwrap_err();
		assert!(matches!(error, enroll::EnrollError::InvalidDelay(ref m) if m.contains("365")));
		let (n,): (i64,) =
			sqlx::query_as("SELECT count(*) FROM automation_enrollment WHERE automation_id = $1")
				.bind(&auto.id)
				.fetch_one(&org.db)
				.await
				.unwrap();
		assert_eq!(n, 0);

		let empty = org
			.automation(
				json!({"nodes": [node("trigger", "trigger", json!({}))], "edges": []}),
				"once",
			)
			.await;
		let outcome =
			enroll::enroll_contact(&org.db, &deps, empty.as_ref(), &empty.contact_id, None)
				.await
				.unwrap();
		assert_eq!(
			outcome,
			EnrollOutcome::Skipped {
				reason: SkipReason::NoSteps,
				existing_enrollment_id: None
			}
		);

		// A leading delay schedules the first step and its job.
		let delayed = json!({
			"nodes": [
				node("trigger", "trigger", json!({})),
				node("d", "delay", json!({"amount": 30, "unit": "minutes"})),
			],
			"edges": [edge("e0", "trigger", "d")]
		});
		let auto = org.automation(delayed, "once").await;
		let outcome = enroll::enroll_contact(&org.db, &deps, auto.as_ref(), &auto.contact_id, None)
			.await
			.unwrap();
		assert!(matches!(
			outcome,
			EnrollOutcome::Enrolled {
				delay_ms: 1_800_000,
				..
			}
		));
		assert_eq!(
			enqueue.queued().last().unwrap().delay,
			Duration::from_secs(1800)
		);
	})
	.await;
}

#[tokio::test]
async fn enroll_matching_starts_every_active_automation_with_the_trigger() {
	with_org(|org| async move {
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		let a = org.automation(send_graph(), "once").await;
		let _b = org.automation(send_graph(), "once").await;
		let paused = org.automation(send_graph(), "once").await;
		sqlx::query("UPDATE automation SET status = 'paused' WHERE id = $1")
			.bind(&paused.id)
			.execute(&org.db)
			.await
			.unwrap();
		let mut properties = serde_json::Map::new();
		properties.insert("plan".into(), json!("pro"));
		let n = enroll::enroll_matching(
			&org.db,
			&deps,
			&org.id,
			&a.contact_id,
			"trigger.test",
			properties.clone(),
		)
		.await
		.unwrap();
		assert_eq!(n, 2);
		let (context,): (Value,) = sqlx::query_as(
			"SELECT context FROM automation_enrollment WHERE automation_id = $1 AND contact_id = $2",
		)
		.bind(&a.id)
		.bind(&a.contact_id)
		.fetch_one(&org.db)
		.await
		.unwrap();
		assert_eq!(
			context,
			json!({"eventKey": "trigger.test", "properties": {"plan": "pro"}})
		);
		// `once`: tracking again starts nothing.
		let again = enroll::enroll_matching(
			&org.db,
			&deps,
			&org.id,
			&a.contact_id,
			"trigger.test",
			properties,
		)
		.await
		.unwrap();
		assert_eq!(again, 0);
	})
	.await;
}

// --------------------------------------------- cross-org isolation

#[tokio::test]
async fn organizations_are_isolated() {
	with_orgs(|a, b| async move {
		let mailer = Arc::new(FakeMailer::default());
		let enqueue = Arc::new(FakeEnqueue::default());
		let deps = deps(&mailer, &enqueue);
		let auto_a = a.automation(send_graph(), "once").await;
		let run_a = a.run(&auto_a, "send-1", "send_email").await;
		let auto_b = b.automation(send_graph(), "once").await;
		let run_b = b.run(&auto_b, "send-1", "send_email").await;

		// A job pairing A's enrollment with B's step run claims nothing.
		let forged = AutomationJobData {
			step_run_id: run_b.step_run_id.clone(),
			..run_a.job()
		};
		executor::execute_step(&a.db, &deps, &forged, false).await.unwrap();
		assert!(mailer.sends().is_empty());
		assert_eq!(steps_of(&b.db, &run_b.enrollment_id).await[0].status, "pending");

		// A job naming the wrong organization still runs as the row's.
		let lying = AutomationJobData {
			organization_id: b.id.clone(),
			..run_a.job()
		};
		executor::execute_step(&a.db, &deps, &lying, false).await.unwrap();
		let sends = mailer.sends();
		assert_eq!(sends.len(), 1);
		assert_eq!(sends[0].organization_id, a.id);
		assert_eq!(sends[0].user_id, a.user);
		assert!(enqueue.queued().iter().all(|q| q.organization_id == a.id));

		// Cancels name the organization.
		assert!(!store::cancel_enrollment(&a.db, &b.id, &run_a.enrollment_id).await.unwrap());
		assert_eq!(enrollment_status(&a.db, &run_a.enrollment_id).await, "active");
		let event = subscribers::ContactEvent {
			organization_id: b.id.clone(),
			contact_id: auto_a.contact_id.clone(),
		};
		// B's org naming A's (deleted-looking, since it isn't B's) contact changes nothing in A.
		assert_eq!(subscribers::cancel_for_unsendable_contact(&a.db, &event).await.unwrap(), 0);
		assert_eq!(enrollment_status(&a.db, &run_a.enrollment_id).await, "active");

		// A run whose automation belongs to another organization (a forged
		// row) never sends: the automation is only joined within its org.
		let forged_run = store::new_enrollment_id();
		sqlx::query(
			"INSERT INTO automation_enrollment (id, organization_id, automation_id, version_id, contact_id, status)
			 VALUES ($1, $2, $3, $4, $5, 'active')",
		)
		.bind(&forged_run)
		.bind(&a.id)
		.bind(&auto_b.id)
		.bind(&auto_b.version_id)
		.bind(&auto_a.contact_id)
		.execute(&a.db)
		.await
		.unwrap();
		let step = store::insert_step_run(&a.db, &forged_run, &a.id, "send-1", "send_email", store::now())
			.await
			.unwrap();
		let job = AutomationJobData {
			kind: queue::JOB_RUN_STEP.into(),
			enrollment_id: forged_run.clone(),
			step_run_id: step,
			organization_id: a.id.clone(),
		};
		executor::execute_step(&a.db, &deps, &job, false).await.unwrap();
		assert_eq!(mailer.sends().len(), 1);
		assert_eq!(enrollment_status(&a.db, &forged_run).await, "cancelled");

		// Template lookups are scoped too: B's template id doesn't resolve for A.
		let template_id = format!("tpl_{}", suffix());
		sqlx::query(
			"INSERT INTO template (id, organization_id, created_by_user_id, name, slug, subject) VALUES ($1, $2, $3, 'B secret', $1, 'B subject')",
		)
		.bind(&template_id)
		.bind(&b.id)
		.bind(&b.user)
		.execute(&b.db)
		.await
		.unwrap();
		let resolved = super::resolve_email::resolve_step_email(
			&a.db,
			&a.id,
			&super::resolve_email::SendEmailNodeData {
				template_id: Some(template_id),
				subject: Some("Mine".into()),
				..Default::default()
			},
			&super::resolve_email::StepContact {
				email: "x@y.z".into(),
				..Default::default()
			},
		)
		.await
		.unwrap();
		assert_eq!(resolved.subject, "Mine");
		assert_eq!(resolved.template_name, None);
	})
	.await;
}

#[tokio::test]
async fn contact_events_cancel_only_when_the_database_agrees() {
	with_org(|org| async move {
		let auto = org.automation(send_graph(), "parallel").await;
		let run = org.run(&auto, "send-1", "send_email").await;
		let event = subscribers::ContactEvent {
			organization_id: org.id.clone(),
			contact_id: auto.contact_id.clone(),
		};
		// Stale event: the contact is still subscribed.
		assert_eq!(
			subscribers::cancel_for_unsendable_contact(&org.db, &event)
				.await
				.unwrap(),
			0
		);
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"active"
		);

		sqlx::query("UPDATE contact SET status = 'blocked' WHERE id = $1")
			.bind(&auto.contact_id)
			.execute(&org.db)
			.await
			.unwrap();
		assert_eq!(
			subscribers::cancel_for_unsendable_contact(&org.db, &event)
				.await
				.unwrap(),
			1
		);
		assert_eq!(
			enrollment_status(&org.db, &run.enrollment_id).await,
			"cancelled"
		);
	})
	.await;
}

// ------------------------------------------------- the real queue

struct TestQueue {
	queue: AutomationQueue,
}

impl TestQueue {
	async fn new() -> Option<Self> {
		let url = reloop_service::jobs::redis_url();
		let client = redis::Client::open(url.as_str()).ok()?;
		let mut conn = tokio::time::timeout(
			Duration::from_secs(2),
			client.get_multiplexed_async_connection(),
		)
		.await
		.ok()?
		.ok()?;
		redis::cmd("PING")
			.query_async::<String>(&mut conn)
			.await
			.ok()?;
		let prefix = format!("bulltest{}", hex::encode(rand::random::<[u8; 4]>()));
		Some(Self {
			queue: AutomationQueue::named(&url, &prefix, queue::QUEUE),
		})
	}

	/// Deletes the test prefix; again after a moment, for writes of workers
	/// that were still finishing a job.
	async fn cleanup(&self) {
		let _ = self.queue.obliterate().await;
		tokio::time::sleep(Duration::from_millis(1500)).await;
		let _ = self.queue.obliterate().await;
	}

	fn config(&self) -> reloop_service::jobs::WorkerConfig {
		reloop_service::jobs::WorkerConfig {
			stop_on_shutdown_signal: false,
			shutdown_grace: Duration::from_secs(5),
			lock_duration: Duration::from_secs(5),
			stalled_interval: Duration::from_secs(5),
			..worker::config(&self.queue)
		}
	}
}

async fn wait_until<F, Fut>(secs: u64, mut done: F)
where
	F: FnMut() -> Fut,
	Fut: Future<Output = bool>,
{
	for _ in 0..secs * 20 {
		if done().await {
			return;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	panic!("timed out");
}

#[tokio::test]
async fn enqueue_keeps_a_live_job_and_replaces_a_finished_one() {
	let Some(tq) = TestQueue::new().await else {
		eprintln!("skipping: local Redis not reachable");
		return;
	};
	let q = tq.queue.clone();
	let outcome = tokio::spawn(async move {
		let step = EnqueueStep {
			enrollment_id: "enr_q".into(),
			step_run_id: "astep_q".into(),
			organization_id: "org_q".into(),
			delay: Duration::from_secs(3600),
		};
		q.enqueue(&step).await.unwrap();
		// Same step again (the sweeper, a retry): the delayed job wins.
		q.enqueue(&EnqueueStep {
			delay: Duration::ZERO,
			..step.clone()
		})
		.await
		.unwrap();
		assert_eq!(q.job_state("auto-step-astep_q").await.unwrap(), Some(JobState::Live));
		let opts: Value = serde_json::from_str(&q.job_field("auto-step-astep_q", "opts").await.unwrap().unwrap()).unwrap();
		assert_eq!(opts["delay"], 3_600_000);
		assert_eq!(opts["attempts"], 5);
		assert_eq!(opts["backoff"], json!({"type": "exponential", "delay": 2000}));
		let data: Value = serde_json::from_str(&q.job_field("auto-step-astep_q", "data").await.unwrap().unwrap()).unwrap();
		assert_eq!(
			data,
			json!({"type": "run_step", "enrollmentId": "enr_q", "stepRunId": "astep_q", "organizationId": "org_q"})
		);
		assert_eq!(q.job_state("auto-step-missing").await.unwrap(), None);
	})
	.await;
	tq.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

/// End to end on a real queue: two Rust workers, a duplicate enqueue and the
/// sweeper all race on one run; every step runs once.
#[tokio::test]
async fn workers_on_a_real_queue_run_each_step_once() {
	let Some(tq) = TestQueue::new().await else {
		eprintln!("skipping: local Redis not reachable");
		return;
	};
	let queue = tq.queue.clone();
	let config = tq.config();
	with_org(move |org| async move {
		let graph = json!({
			"nodes": [
				node("trigger", "trigger", json!({})),
				node("s1", "send_email", json!({"from": "a@example.test", "subject": "One"})),
				node("d", "delay", json!({"amount": 0, "unit": "minutes"})),
				node("s2", "send_email", json!({"from": "a@example.test", "subject": "Two"})),
			],
			"edges": [edge("e0", "trigger", "s1"), edge("e1", "s1", "d"), edge("e2", "d", "s2")]
		});
		let auto = org.automation(graph, "once").await;
		let mailer = Arc::new(FakeMailer::slow(Duration::from_millis(30)));
		let deps = Deps {
			mailer: mailer.clone(),
			enqueue: Arc::new(queue.clone()),
		};
		let w1 = worker::start(org.db.clone(), deps.clone(), &queue, config.clone())
			.await
			.unwrap();
		let w2 = worker::start(org.db.clone(), deps.clone(), &queue, config.clone())
			.await
			.unwrap();

		let outcome = enroll::enroll_contact(&org.db, &deps, auto.as_ref(), &auto.contact_id, None)
			.await
			.unwrap();
		let EnrollOutcome::Enrolled {
			enrollment_id,
			step_run_id,
			..
		} = outcome
		else {
			panic!()
		};
		// A stray duplicate and a sweep (due steps, inside the stale window)
		// while it runs.
		let dup = EnqueueStep {
			enrollment_id: enrollment_id.clone(),
			step_run_id,
			organization_id: org.id.clone(),
			delay: Duration::ZERO,
		};
		let _ = queue.enqueue(&dup).await;
		let _ = sweeper::sweep(
			&org.db,
			&queue,
			store::now() + chrono::Duration::minutes(5),
			Some(&org.id),
		)
		.await;

		let db = org.db.clone();
		let id = enrollment_id.clone();
		wait_until(20, || {
			let (db, id) = (db.clone(), id.clone());
			async move { enrollment_status(&db, &id).await == "completed" }
		})
		.await;
		w1.shutdown().await;
		w2.shutdown().await;

		let subjects: Vec<_> = mailer
			.sends()
			.into_iter()
			.map(|s| s.node.subject.unwrap_or_default())
			.collect();
		assert_eq!(subjects, ["One", "Two"]);
		let steps = steps_of(&org.db, &enrollment_id).await;
		assert_eq!(
			steps
				.iter()
				.map(|s| (s.node_id.as_str(), s.status.as_str()))
				.collect::<Vec<_>>(),
			[("s1", "completed"), ("d", "completed"), ("s2", "completed")]
		);
	})
	.await;
	tq.cleanup().await;
}

fn interop_script() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bullmq-interop/automation.ts")
}

fn bun(args: &[&str]) -> Option<Vec<Value>> {
	let output = Command::new("bun")
		.arg(interop_script())
		.args(args)
		.output()
		.ok()?;
	assert!(
		output.status.success(),
		"bun {args:?} failed: {}",
		String::from_utf8_lossy(&output.stderr)
	);
	Some(
		String::from_utf8_lossy(&output.stdout)
			.lines()
			.filter_map(|line| serde_json::from_str(line).ok())
			.collect(),
	)
}

fn bun_available() -> bool {
	Command::new("bun").arg("--version").output().is_ok()
}

/// TS producer (the real Node `bullmq`, TS's options) → Rust worker, and
/// Rust producer → TS worker, on `automation-queue` with `run_step` jobs.
#[tokio::test]
async fn node_and_rust_share_the_automation_queue() {
	let Some(tq) = TestQueue::new().await else {
		eprintln!("skipping: local Redis not reachable");
		return;
	};
	if !bun_available() {
		eprintln!("skipping: bun not installed");
		return;
	}
	let queue = tq.queue.clone();
	let config = tq.config();
	with_org(move |org| async move {
		let url = reloop_service::jobs::redis_url();
		let auto = org.automation(send_graph(), "parallel").await;

		// Node → Rust: TS enqueues a step; the Rust worker runs it.
		let run = org.run(&auto, "send-1", "send_email").await;
		let produced = {
			let (url, prefix) = (url.clone(), queue.prefix().to_string());
			let (e, s, o) = (
				run.enrollment_id.clone(),
				run.step_run_id.clone(),
				run.organization_id.clone(),
			);
			tokio::task::spawn_blocking(move || bun(&["produce", &url, &prefix, &e, &s, &o]))
				.await
				.unwrap()
				.unwrap()
		};
		assert_eq!(produced[0]["produced"], 1);
		let job_id = queue::job_id(&run.step_run_id);
		let raw_opts: Value =
			serde_json::from_str(&queue.job_field(&job_id, "opts").await.unwrap().unwrap())
				.unwrap();
		assert_eq!(raw_opts["removeOnComplete"], json!({"count": 200}));
		assert_eq!(
			raw_opts["backoff"],
			json!({"type": "exponential", "delay": 2000})
		);

		let mailer = Arc::new(FakeMailer::default());
		let rust_queue = Arc::new(queue.clone());
		let deps = Deps {
			mailer: mailer.clone(),
			enqueue: rust_queue.clone(),
		};
		let worker = worker::start(org.db.clone(), deps.clone(), &queue, config)
			.await
			.unwrap();
		let (db, step) = (org.db.clone(), run.step_run_id.clone());
		wait_until(15, || {
			let (db, step) = (db.clone(), step.clone());
			async move {
				let (s,): (String,) =
					sqlx::query_as("SELECT status::text FROM automation_step_run WHERE id = $1")
						.bind(&step)
						.fetch_one(&db)
						.await
						.unwrap();
				s == "completed"
			}
		})
		.await;
		worker.shutdown().await;
		assert_eq!(mailer.sends().len(), 1);
		assert_eq!(
			mailer.sends()[0].idempotency_key,
			send_idempotency_key(&run.enrollment_id, &run.step_run_id)
		);

		// The Rust worker queued the 1-day delay step; Rust → Node: a due
		// step the Rust side enqueues is consumed by the TS worker as TS
		// would have written it.
		let run2 = org.run(&auto, "send-1", "send_email").await;
		queue
			.enqueue(&EnqueueStep {
				enrollment_id: run2.enrollment_id.clone(),
				step_run_id: run2.step_run_id.clone(),
				organization_id: run2.organization_id.clone(),
				delay: Duration::ZERO,
			})
			.await
			.unwrap();
		let consumed = {
			let (url, prefix) = (url.clone(), queue.prefix().to_string());
			tokio::task::spawn_blocking(move || bun(&["consume", &url, &prefix, "1"]))
				.await
				.unwrap()
				.unwrap()
		};
		let job = &consumed[0];
		assert_eq!(job["id"], queue::job_id(&run2.step_run_id));
		assert_eq!(job["name"], "run_step");
		assert_eq!(
			job["data"],
			json!({
				"type": "run_step", "enrollmentId": run2.enrollment_id,
				"stepRunId": run2.step_run_id, "organizationId": run2.organization_id
			})
		);
		assert_eq!(job["opts"]["attempts"], 5);
		assert_eq!(
			job["opts"]["backoff"],
			json!({"type": "exponential", "delay": 2000})
		);
		assert_eq!(job["finalAttempt"], false);
	})
	.await;
	tq.cleanup().await;
}
