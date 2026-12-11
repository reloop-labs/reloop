//! Batch jobs (`job-processor.ts`): the Redis record at
//! `tools:email-health-check:<token>` (1 h) and the background run that
//! fills it. Rows are checked a few at a time with one MX lookup per domain
//! per job.

use std::{
	collections::HashMap,
	future::Future,
	sync::{Arc, Mutex},
	time::Duration,
};

use reloop_service::cache::RedisCache;
use tokio::sync::OnceCell;

use super::{
	health::with_health,
	models::{
		BatchJob, BatchRowResult, BatchSummary, HealthAttributes, HealthMailServer,
		HealthPresentation, HealthReason, HealthState, HealthStatus, JobStatus,
	},
};
use crate::{
	config::limits::BATCH_JOB_TTL_SECONDS,
	routes::tools::temp_email_checker::{
		check_address,
		dns::{CheckDns, DnsblLookup, MxLookup},
		js::{iso_now, join_all},
		models::CheckVerdict,
		score::CheckFlag,
	},
};

/// Addresses checked at once within one job (each costs up to ~3 queries).
pub const BATCH_CONCURRENCY: usize = 3;

/// Bound on each Redis call of a job, so a stalled Redis can't pin a slot.
const REDIS_DEADLINE: Duration = Duration::from_secs(2);

pub fn job_key(token: &str) -> String {
	format!("email-health-check:{token}")
}

/// Where job records live. A trait so tests run without Redis.
pub trait JobStore: Send + Sync {
	fn load(&self, token: &str) -> impl Future<Output = Option<BatchJob>> + Send;
	fn save(&self, job: &BatchJob) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl JobStore for RedisCache {
	async fn load(&self, token: &str) -> Option<BatchJob> {
		tokio::time::timeout(REDIS_DEADLINE, self.get::<BatchJob>(&job_key(token)))
			.await
			.ok()
			.flatten()
	}

	async fn save(&self, job: &BatchJob) -> anyhow::Result<()> {
		tokio::time::timeout(
			REDIS_DEADLINE,
			self.set_strict(&job_key(&job.token), job, Some(BATCH_JOB_TTL_SECONDS)),
		)
		.await
		.map_err(|_| anyhow::anyhow!("Redis did not answer in time"))?
	}
}

/// `createBatchJobRecord`.
pub fn new_job(
	token: String,
	total_uploaded: u32,
	total_unique: u32,
	duplicates_removed: u32,
) -> BatchJob {
	BatchJob {
		token,
		status: JobStatus::Queued,
		created_at: iso_now(),
		completed_at: None,
		total_uploaded,
		total_unique,
		duplicates_removed,
		results: Vec::new(),
		summary: None,
		error: None,
	}
}

/// `updateBatchJobRecord`: applies `patch` to the stored record. Does
/// nothing when the record is gone (expired), as in TS.
async fn update<S: JobStore>(store: &S, token: &str, patch: impl FnOnce(&mut BatchJob)) {
	let Some(mut job) = store.load(token).await else {
		return;
	};
	patch(&mut job);
	if let Err(error) = store.save(&job).await {
		tracing::warn!(error = %error, "Could not update a batch job record");
	}
}

/// One MX lookup per domain per job; concurrent rows of the same domain
/// share it (`mxCache` of promises).
struct JobDns<'a, D> {
	inner: &'a D,
	mx: Mutex<HashMap<String, Arc<OnceCell<MxLookup>>>>,
}

impl<D: CheckDns> CheckDns for JobDns<'_, D> {
	async fn mx(&self, domain: &str) -> MxLookup {
		let key = domain.to_lowercase();
		let cell = {
			let mut map = self.mx.lock().unwrap_or_else(|poison| poison.into_inner());
			map.entry(key.clone()).or_default().clone()
		};
		cell.get_or_init(|| self.inner.mx(&key)).await.clone()
	}

	async fn dnsbl(&self, domain: &str) -> DnsblLookup {
		self.inner.dnsbl(domain).await
	}

	async fn disposable_mx(&self, mx_hosts: &[String]) -> bool {
		self.inner.disposable_mx(mx_hosts).await
	}

	async fn implicit_mx(&self, domain: &str) -> bool {
		self.inner.implicit_mx(domain).await
	}
}

/// The row for an address the check refused (empty or too long).
fn failed_row(email: String, row_number: u32) -> BatchRowResult {
	BatchRowResult {
		row_number,
		domain: None,
		verdict: CheckVerdict::Invalid,
		is_valid_syntax: false,
		is_disposable: false,
		is_role_address: false,
		is_free_provider: false,
		mx_records: Vec::new(),
		confidence: 0.0,
		risk_score: 1.0,
		flags: vec![CheckFlag::InvalidSyntax],
		health: HealthPresentation {
			status: HealthStatus::Fail,
			summary: "Failed validation evaluation.".into(),
			state: HealthState::Undeliverable,
			score: 0,
			reason: HealthReason::InvalidSyntax,
			user: email.clone(),
			domain: None,
			tag: None,
			attributes: HealthAttributes {
				free: false,
				role: false,
				disposable: false,
				accept_all: false,
				tag: false,
				numerical_characters: 0,
				alphabetical_characters: 0,
				unicode_symbols: 0,
				mailbox_full: false,
				no_reply: false,
				secure_email_gateway: false,
			},
			mail_server: HealthMailServer {
				smtp_provider: None,
				mx_record: None,
				mx_records: Vec::new(),
				implicit_mx_record: false,
				has_mx: false,
			},
		},
		email,
	}
}

async fn check_row<D: CheckDns>(dns: &D, email: String, row_number: u32) -> BatchRowResult {
	let Ok(check) = check_address(dns, &email).await else {
		return failed_row(email, row_number);
	};
	let checked = with_health(dns, &email, check).await;
	let check = checked.check;
	BatchRowResult {
		row_number,
		domain: check.domain,
		verdict: check.verdict,
		is_valid_syntax: check.is_valid_syntax,
		is_disposable: check.is_disposable,
		is_role_address: check.is_role_address,
		is_free_provider: check.is_free_provider,
		mx_records: check.mx_records,
		confidence: check.confidence,
		risk_score: check.risk_score,
		flags: check.flags,
		health: checked.health,
		email,
	}
}

/// Checks every address, [`BATCH_CONCURRENCY`] at a time, in input order.
pub async fn check_rows<D: CheckDns>(dns: &D, emails: Vec<String>) -> Vec<BatchRowResult> {
	let job_dns = JobDns {
		inner: dns,
		mx: Mutex::default(),
	};
	let mut results = Vec::with_capacity(emails.len());
	let mut rows = emails.into_iter().enumerate();
	loop {
		let chunk: Vec<_> = rows
			.by_ref()
			.take(BATCH_CONCURRENCY)
			.map(|(index, email)| check_row(&job_dns, email, index as u32 + 1))
			.collect();
		if chunk.is_empty() {
			break;
		}
		results.extend(join_all(chunk).await);
	}
	results
}

/// The list summary. Averages and percentages round like `Math.round`.
pub fn summarize(
	results: &[BatchRowResult],
	total_uploaded: u32,
	duplicates_removed: u32,
) -> BatchSummary {
	let mut summary = BatchSummary {
		total_uploaded,
		total_unique: results.len() as u32,
		duplicates_removed,
		deliverable_count: 0,
		risky_count: 0,
		disposable_count: 0,
		invalid_count: 0,
		no_mx_count: 0,
		avg_risk_score: 0.0,
		healthy_pct: 0.0,
	};
	let mut total_risk = 0.0;
	for row in results {
		match row.verdict {
			CheckVerdict::Deliverable => summary.deliverable_count += 1,
			CheckVerdict::Risky => summary.risky_count += 1,
			CheckVerdict::Disposable => summary.disposable_count += 1,
			CheckVerdict::Invalid => summary.invalid_count += 1,
		}
		if row.mx_records.is_empty() {
			summary.no_mx_count += 1;
		}
		total_risk += row.risk_score;
	}
	if !results.is_empty() {
		let count = results.len() as f64;
		summary.avg_risk_score = js_round(total_risk / count * 100.0) / 100.0;
		summary.healthy_pct = js_round(f64::from(summary.deliverable_count) / count * 100.0);
	}
	summary
}

/// `Math.round`: halves round up (towards +∞).
fn js_round(value: f64) -> f64 {
	(value + 0.5).floor()
}

/// `processBatchJob`: marks the job running, checks every row, then stores
/// the results and summary (or `failed` if the run panicked).
pub async fn process<D, S>(dns: Arc<D>, store: S, token: String, emails: Vec<String>)
where
	D: CheckDns + 'static,
	S: JobStore + 'static,
{
	update(&store, &token, |job| job.status = JobStatus::Running).await;

	let run = tokio::spawn({
		let dns = dns.clone();
		async move { check_rows(&*dns, emails).await }
	});
	match run.await {
		Ok(results) => {
			let existing = store.load(&token).await;
			let total_unique = results.len() as u32;
			let summary = summarize(
				&results,
				existing
					.as_ref()
					.map_or(total_unique, |job| job.total_uploaded),
				existing.as_ref().map_or(0, |job| job.duplicates_removed),
			);
			tracing::info!(
				total_unique,
				healthy_pct = summary.healthy_pct,
				"Batch job completed"
			);
			update(&store, &token, |job| {
				job.status = JobStatus::Done;
				job.completed_at = Some(iso_now());
				job.results = results;
				job.summary = Some(summary);
			})
			.await;
		}
		Err(error) => {
			tracing::error!(error = %error, "Batch job failed");
			update(&store, &token, |job| {
				job.status = JobStatus::Failed;
				job.completed_at = Some(iso_now());
				job.error = Some("Batch job failed".into());
			})
			.await;
		}
	}
}
