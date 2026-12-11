//! Parity with the TS health check and batch processor (goldens recorded
//! from `singleEmailHealthCheckController` and `processBatchJob` against the
//! `FakeDns::golden` tables), the TS unit tests, and the batch handler's
//! order of checks.

use std::{
	collections::HashMap,
	sync::{Arc, Mutex, atomic::Ordering},
};

use axum::{
	body::Body,
	extract::{Path, Request, State},
	http::header,
};
use serde_json::Value;

use super::{
	batch_create, batch_poll,
	health::health_check,
	is_token_shape,
	job::{self, JobStore, check_rows, summarize},
	models::{BatchJob, HealthReason, HealthState, HealthStatus, JobStatus},
	random_token,
};
use crate::{
	config::{Config, limits::MAX_CONCURRENT_BATCH_JOBS},
	routes::tools::temp_email_checker::{fixture::FakeDns, models::CheckVerdict},
	state::AppState,
};

const HEALTH_GOLDEN: &str = include_str!("testdata/health.golden.json");
const BATCH_GOLDEN: &str = include_str!("testdata/batch.golden.json");

#[tokio::test]
async fn single_matches_ts_golden() {
	let dns = FakeDns::golden();
	let golden: serde_json::Map<String, Value> = serde_json::from_str(HEALTH_GOLDEN).unwrap();
	for (input, want) in golden {
		let got = health_check(&dns, &input).await.unwrap();
		assert_eq!(
			serde_json::to_string(&got).unwrap(),
			serde_json::to_string(&want).unwrap(),
			"input {input:?}"
		);
	}
}

/// `test/email-health-check.test.ts`, single address cases.
#[tokio::test]
async fn single_ts_unit_cases() {
	let dns = FakeDns::golden();
	let role = health_check(&dns, "support@acme.corp").await.unwrap();
	assert_eq!(role.check.verdict, CheckVerdict::Risky);
	assert_eq!(role.health.state, HealthState::Risky);
	assert_eq!(role.health.score, 65);
	assert_eq!(role.health.reason, HealthReason::RoleBased);
	assert_eq!(role.health.status, HealthStatus::Warn);

	let no_mx = health_check(&dns, "user@nomx2.com").await.unwrap();
	assert_eq!(no_mx.check.verdict, CheckVerdict::Invalid);
	assert_eq!(no_mx.health.reason, HealthReason::NoMxRecords);
	assert!(no_mx.health.summary.contains("no active MX"));

	let implicit = health_check(&dns, "user@nomx.com").await.unwrap();
	assert!(implicit.health.mail_server.implicit_mx_record);
	assert_eq!(
		implicit.health.mail_server.mx_record.as_deref(),
		Some("nomx.com")
	);
}

#[tokio::test]
async fn batch_rows_and_summary_match_ts_golden() {
	let golden: Value = serde_json::from_str(BATCH_GOLDEN).unwrap();
	let emails: Vec<String> = serde_json::from_value(golden["emails"].clone()).unwrap();
	// TS `processBatchJob` only overrides `lookupMx`; the recording's SURBL
	// lookups went to the real resolver and listed nothing.
	let mut dns = FakeDns::golden();
	dns.listed.clear();
	let rows = check_rows(&dns, emails).await;
	assert_eq!(
		serde_json::to_string(&rows).unwrap(),
		serde_json::to_string(&golden["results"]).unwrap()
	);
	let summary = summarize(&rows, 16, 2);
	assert_eq!(
		serde_json::to_string(&summary).unwrap(),
		serde_json::to_string(&golden["summary"]).unwrap()
	);
}

/// One MX lookup per domain per job (`mxCache`), from the TS test.
#[tokio::test]
async fn batch_caches_mx_per_domain() {
	let dns = FakeDns::golden();
	let emails = [
		"alice@google.com",
		"bob@google.com",
		"charlie@GOOGLE.com",
		"support@acme.corp",
		"fake@mailinator.com",
		"bad-syntax@",
	]
	.map(String::from)
	.to_vec();
	let rows = check_rows(&dns, emails).await;
	assert_eq!(rows.len(), 6);
	assert_eq!(dns.mx_calls.load(Ordering::SeqCst), 3);
	assert_eq!(
		rows.iter().map(|r| r.row_number).collect::<Vec<_>>(),
		[1, 2, 3, 4, 5, 6]
	);
	let summary = summarize(&rows, 6, 0);
	assert_eq!(summary.invalid_count, 4); // google.com has no MX in the fixture
	assert_eq!(summary.healthy_pct, 0.0);
}

#[derive(Clone, Default)]
struct MemoryStore(Arc<Mutex<HashMap<String, BatchJob>>>);

impl JobStore for MemoryStore {
	async fn load(&self, token: &str) -> Option<BatchJob> {
		self.0.lock().unwrap().get(token).cloned()
	}

	async fn save(&self, record: &BatchJob) -> anyhow::Result<()> {
		self.0
			.lock()
			.unwrap()
			.insert(record.token.clone(), record.clone());
		Ok(())
	}
}

#[tokio::test]
async fn a_job_runs_to_done_and_keeps_upload_counts() {
	let store = MemoryStore::default();
	let token = random_token().unwrap();
	store
		.save(&job::new_job(token.clone(), 3, 2, 1))
		.await
		.unwrap();
	job::process(
		Arc::new(FakeDns::golden()),
		store.clone(),
		token.clone(),
		vec!["info@acme.com".into(), "x@temp-mail.org".into()],
	)
	.await;
	let done = store.load(&token).await.unwrap();
	assert_eq!(done.status, JobStatus::Done);
	assert!(done.completed_at.is_some());
	let summary = done.summary.unwrap();
	assert_eq!(
		(
			summary.total_uploaded,
			summary.total_unique,
			summary.duplicates_removed
		),
		(3, 2, 1)
	);
	// The stored record round-trips through JSON (Redis) unchanged.
	let text = serde_json::to_string(&done.results).unwrap();
	let back: Vec<super::models::BatchRowResult> = serde_json::from_str(&text).unwrap();
	assert_eq!(back, done.results);

	// A record that expired is not recreated.
	let gone = MemoryStore::default();
	job::process(
		Arc::new(FakeDns::golden()),
		gone.clone(),
		"t".into(),
		vec![],
	)
	.await;
	assert!(gone.0.lock().unwrap().is_empty());
}

#[test]
fn tokens_are_128_bit_hex() {
	let token = random_token().unwrap();
	assert!(is_token_shape(&token));
	assert_ne!(token, random_token().unwrap());
	assert!(!is_token_shape("test-abc"));
	assert!(!is_token_shape(&token.to_uppercase()));
}

/// Redis is unreachable: limits and the DNS budget fail open, the job
/// record cannot be written.
fn offline_state() -> AppState {
	let mut config = Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	AppState::new(Arc::new(config)).unwrap()
}

fn json_request(body: &str) -> Request {
	Request::builder()
		.method("POST")
		.uri("/api/tools/v1/email-health-check/batch")
		.header(header::CONTENT_TYPE, "application/json")
		.body(Body::from(body.to_string()))
		.unwrap()
}

async fn create(state: &AppState, request: Request) -> (u16, String) {
	match batch_create(State(state.clone()), request).await {
		Ok(response) => (200, serde_json::to_string(&response.0).unwrap()),
		Err(error) => (error.status.as_u16(), error.body.message.clone()),
	}
}

#[tokio::test]
async fn batch_checks_run_in_contract_order() {
	let state = offline_state();

	// 1. No slot: 503 before the body is even read.
	let held: Vec<_> = (0..MAX_CONCURRENT_BATCH_JOBS)
		.map(|_| state.batch_slots.try_reserve().unwrap())
		.collect();
	assert_eq!(
		create(&state, json_request("{not json")).await,
		(503, "Batch checks are busy".into())
	);
	drop(held);

	// 2-3. Parse errors after the (fail-open) limit; the slot is released.
	for (body, status, message) in [
		("{not json", 400, "Malformed request body"),
		("{}", 400, "Missing emails or file"),
		(r#"{"emails":[]}"#, 400, "Invalid email list"),
		(r#"{"emails":"a@b.com"}"#, 422, "Invalid request"),
		(r#"{"file":""}"#, 400, "Empty file"),
		(r#"{"file":7}"#, 422, "Invalid request"),
	] {
		assert_eq!(
			create(&state, json_request(body)).await,
			(status, message.into()),
			"{body}"
		);
	}
	let too_many = serde_json::json!({ "emails": vec!["a@b.com"; 1001] }).to_string();
	assert_eq!(create(&state, json_request(&too_many)).await.0, 422);
	let long = serde_json::json!({ "emails": ["a".repeat(321)] }).to_string();
	assert_eq!(create(&state, json_request(&long)).await.0, 422);

	// 4-5. Valid input: budget fails open, the record write fails, no job.
	assert_eq!(
		create(&state, json_request(r#"{"emails":["a@b.com"]}"#)).await,
		(503, "Batch checks are unavailable".into())
	);
	assert_eq!(state.batch_slots.available(), MAX_CONCURRENT_BATCH_JOBS);
}

#[tokio::test]
async fn multipart_uploads_are_parsed_and_capped() {
	let state = offline_state();
	let multipart = |parts: &str| {
		Request::builder()
			.method("POST")
			.uri("/api/tools/v1/email-health-check/batch")
			.header(header::CONTENT_TYPE, "multipart/form-data; boundary=XyZ")
			.body(Body::from(parts.replace('\n', "\r\n")))
			.unwrap()
	};
	let file = |name: &str, content: &str| {
		format!(
			"--XyZ\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\nContent-Type: text/csv\n\n{content}\n--XyZ--\n"
		)
	};
	// A parsed file reaches the record write (which fails offline).
	assert_eq!(
		create(&state, multipart(&file("list.csv", "email\na@b.com"))).await,
		(503, "Batch checks are unavailable".into())
	);
	assert_eq!(
		create(&state, multipart(&file("list.csv", "email"))).await,
		(400, "No email addresses found".into())
	);
	let big = "a@b.com\n".repeat(70_000);
	assert_eq!(
		create(&state, multipart(&file("big.csv", &big))).await.0,
		422
	);
	assert_eq!(
		create(&state, multipart("--XyZ--\n")).await,
		(400, "Missing emails or file".into())
	);
}

#[tokio::test]
async fn poll_validates_the_token_before_redis() {
	let state = offline_state();
	let poll = |token: String| {
		let state = state.clone();
		async move {
			batch_poll(State(state), Path(token))
				.await
				.map(|_| ())
				.unwrap_err()
		}
	};
	assert_eq!(poll("x".repeat(65)).await.status.as_u16(), 422);
	let missing = poll("not-a-token".into()).await;
	assert_eq!(missing.status.as_u16(), 404);
	assert_eq!(missing.body.message, "Job not found");
	assert_eq!(poll(random_token().unwrap()).await.status.as_u16(), 404);
}
