//! Wire interop between `reloop_service::jobs` (the official BullMQ Rust
//! client, `bullmq-official`) and the Node `bullmq` the TS services run
//! (node_modules, 5.74.1), both ways and mixed on one queue, with campaigns'
//! queue name, job names, job ids and default options and workflow's
//! `webhook-retry` deliveries.
//!
//! The Rust client ships Lua scripts from a newer BullMQ than 5.74.1; these
//! tests are what shows the two script generations agree on the Redis layout
//! for everything Reloop uses (add with id dedup, delayed, retries with
//! backoff, custom backoff, retention, stalled-job recovery).
//!
//! Needs the local Redis and `bun`; skipped with a note otherwise. Each run
//! uses its own key prefix (`bullinterop<random>`) so it never touches a
//! running service's queues, and deletes its keys afterwards.

use std::{
	collections::HashMap,
	future::Future,
	path::PathBuf,
	process::Command,
	sync::{Arc, Mutex},
	time::Duration,
};

use redis::AsyncCommands;
use reloop_service::jobs::{
	self, BackoffStrategy, HandlerError, Job, JobOptions, RedisConnection, RemoveOnFinish,
	WorkerConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// campaigns' `CampaignJobData`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum CampaignJob {
	#[serde(rename_all = "camelCase")]
	StartCampaign {
		campaign_id: String,
		organization_id: String,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		api_key_id: Option<String>,
	},
	#[serde(rename_all = "camelCase")]
	SendBatch {
		campaign_id: String,
		organization_id: String,
		batch_index: u32,
		#[serde(default, skip_serializing_if = "Option::is_none")]
		api_key_id: Option<String>,
		/// Test only: fail the first attempt.
		#[serde(default, skip_serializing_if = "std::ops::Not::not")]
		fail_once: bool,
	},
}

fn script() -> PathBuf {
	PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/bullmq-interop/node.ts")
}

fn bun(args: &[&str]) -> Vec<Value> {
	let output = Command::new("bun")
		.arg(script())
		.args(args)
		.output()
		.expect("bun runs");
	assert!(
		output.status.success(),
		"bun {args:?} failed: {}",
		String::from_utf8_lossy(&output.stderr)
	);
	String::from_utf8_lossy(&output.stdout)
		.lines()
		.filter_map(|line| serde_json::from_str(line).ok())
		.collect()
}

/// [`bun`] on a blocking thread, so Rust workers run meanwhile.
async fn bun_bg(args: Vec<String>) -> Vec<Value> {
	tokio::task::spawn_blocking(move || bun(&args.iter().map(String::as_str).collect::<Vec<_>>()))
		.await
		.unwrap()
}

async fn setup() -> Option<String> {
	let url = jobs::redis_url();
	let client = redis::Client::open(url.as_str()).ok()?;
	let Ok(Ok(mut conn)) = tokio::time::timeout(
		Duration::from_secs(2),
		client.get_multiplexed_async_connection(),
	)
	.await
	else {
		eprintln!("skipping: local Redis not reachable");
		return None;
	};
	if redis::cmd("PING")
		.query_async::<String>(&mut conn)
		.await
		.is_err()
	{
		eprintln!("skipping: local Redis not reachable");
		return None;
	}
	if Command::new("bun").arg("--version").output().is_err() {
		eprintln!("skipping: bun not installed");
		return None;
	}
	Some(url)
}

async fn redis_conn(url: &str) -> redis::aio::MultiplexedConnection {
	redis::Client::open(url)
		.unwrap()
		.get_multiplexed_async_connection()
		.await
		.unwrap()
}

/// Runs `body(url, prefix)` under a fresh prefix and deletes its keys after,
/// even when it panics.
async fn with_prefix<F, Fut>(body: F)
where
	F: FnOnce(String, String) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Some(url) = setup().await else {
		return;
	};
	let prefix = format!("bullinterop{}", hex::encode(rand::random::<[u8; 4]>()));
	let outcome = tokio::spawn(body(url.clone(), prefix.clone())).await;
	let mut redis = redis_conn(&url).await;
	let keys: Vec<String> = redis.keys(format!("{prefix}:*")).await.unwrap_or_default();
	for chunk in keys.chunks(500) {
		let _: Result<(), _> = redis.del(chunk).await;
	}
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

fn test_config(prefix: &str) -> WorkerConfig {
	WorkerConfig {
		prefix: prefix.to_string(),
		stop_on_shutdown_signal: false,
		shutdown_grace: Duration::from_secs(5),
		lock_duration: Duration::from_secs(1),
		stalled_interval: Duration::from_secs(1),
		..WorkerConfig::default()
	}
}

async fn until<F: FnMut() -> bool>(secs: u64, mut done: F) -> bool {
	for _ in 0..secs * 20 {
		if done() {
			return true;
		}
		tokio::time::sleep(Duration::from_millis(50)).await;
	}
	done()
}

fn webhook_retry(calls: Arc<Mutex<Vec<(u32, String)>>>) -> jobs::BackoffStrategyFn {
	jobs::backoff_strategy(move |attempts, kind, _error| {
		calls.lock().unwrap().push((attempts, kind.to_string()));
		(kind == "webhook-retry").then(|| Duration::from_millis(100))
	})
}

#[tokio::test]
async fn node_producer_rust_worker() {
	with_prefix(|url, prefix| async move {
		let cmp = "cmp_interop1";
		bun(&["produce", &url, &prefix, cmp]);
		let mut redis = redis_conn(&url).await;

		// What Node stores decodes as is: the crate silently falls back to
		// empty options on a decode error, which would drop `attempts`.
		let raw: String = redis
			.hget(
				format!("{prefix}:campaign-send:campaign-start-{cmp}"),
				"opts",
			)
			.await
			.unwrap();
		let opts: Value = serde_json::from_str(&raw).unwrap();
		assert_eq!(
			opts["backoff"],
			json!({"type": "exponential", "delay": 2000})
		);
		assert_eq!(opts["removeOnComplete"], json!({"count": 200}));
		let conn = RedisConnection::new(url.clone());
		let reader = jobs::open_queue_in::<CampaignJob>(&conn, &prefix, "campaign-send")
			.await
			.unwrap();
		let start = reader
			.get_job(&format!("campaign-start-{cmp}"))
			.await
			.unwrap()
			.unwrap();
		assert_eq!(start.opts().attempts, Some(5));
		assert!(matches!(
			start.opts().backoff,
			Some(BackoffStrategy::Exponential(2000))
		));
		assert!(matches!(
			start.opts().remove_on_fail,
			Some(RemoveOnFinish::Options(ref keep)) if keep.count == Some(500)
		));
		assert_eq!(
			reader
				.get_job_state(&format!("campaign-start-{cmp}"))
				.await
				.unwrap(),
			jobs::JobState::Delayed
		);

		type Seen = Arc<Mutex<HashMap<String, (String, CampaignJob, u32, u64)>>>;
		let seen: Seen = Arc::default();
		let worker = jobs::spawn_worker(&conn, "campaign-send", test_config(&prefix), {
			let seen = seen.clone();
			move |job: Job, data: CampaignJob, _cancel| {
				let seen = seen.clone();
				async move {
					if matches!(
						data,
						CampaignJob::SendBatch {
							fail_once: true,
							..
						}
					) && job.attempts_made() == 0
					{
						return Err::<(), HandlerError>("interop: fail once".into());
					}
					let waited = job
						.processed_on()
						.unwrap_or(0)
						.saturating_sub(job.timestamp());
					seen.lock().unwrap().insert(
						job.id().to_string(),
						(job.name().to_string(), data, job.attempts_made(), waited),
					);
					Ok(())
				}
			}
		})
		.await
		.unwrap();
		// The retry waits campaigns' 2 s exponential backoff.
		let all = until(15, || seen.lock().unwrap().len() >= 3).await;
		worker.shutdown().await;
		let seen = seen.lock().unwrap().clone();
		assert!(all, "only processed {:?}", seen.keys());

		let (name, data, attempts, waited) = &seen[&format!("campaign-start-{cmp}")];
		assert_eq!(name, "start_campaign");
		assert_eq!(
			*data,
			CampaignJob::StartCampaign {
				campaign_id: cmp.into(),
				organization_id: "org_interop".into(),
				api_key_id: None,
			}
		);
		assert_eq!(*attempts, 0);
		assert!(*waited >= 300, "delayed job ran after {waited} ms");
		assert_eq!(
			seen[&format!("campaign-send-{cmp}-0")].1,
			CampaignJob::SendBatch {
				campaign_id: cmp.into(),
				organization_id: "org_interop".into(),
				batch_index: 0,
				api_key_id: Some("api_key_x".into()),
				fail_once: false,
			}
		);
		assert_eq!(
			seen[&format!("campaign-send-{cmp}-1")].2,
			1,
			"second attempt"
		);
		let retried: HashMap<String, String> = redis
			.hgetall(format!("{prefix}:campaign-send:campaign-send-{cmp}-1"))
			.await
			.unwrap();
		assert_eq!(retried["atm"], "2", "{retried:?}");
		let completed: u64 = redis
			.zcard(format!("{prefix}:campaign-send:completed"))
			.await
			.unwrap();
		assert_eq!(completed, 3);

		// workflow's custom `webhook-retry` backoff: the Rust worker retries
		// through its strategy, called like Node's `backoffStrategy`.
		let calls = Arc::new(Mutex::new(Vec::new()));
		let strategy_calls = Arc::new(Mutex::new(Vec::new()));
		let config = WorkerConfig {
			backoff_strategy: Some(webhook_retry(strategy_calls.clone())),
			..test_config(&prefix)
		};
		let worker = jobs::spawn_worker(&conn, "webhook-delivery", config, {
			let calls = calls.clone();
			move |job: Job, _data: Value, _cancel| {
				let calls = calls.clone();
				async move {
					calls
						.lock()
						.unwrap()
						.push((job.id().to_string(), job.attempts_made()));
					if job.attempts_made() == 0 {
						return Err::<(), HandlerError>("endpoint down".into());
					}
					Ok(())
				}
			}
		})
		.await
		.unwrap();
		until(10, || calls.lock().unwrap().len() >= 2).await;
		worker.shutdown().await;
		assert_eq!(
			*calls.lock().unwrap(),
			[(format!("whd_{cmp}"), 0), (format!("whd_{cmp}"), 1)]
		);
		assert_eq!(
			*strategy_calls.lock().unwrap(),
			[(1, "webhook-retry".to_string())]
		);

		// Without a strategy the job fails on its first error instead of
		// retrying in a loop (the crate alone retries custom types at once).
		let id_b = format!("whd_{cmp}_b");
		bun(&["produce-webhook", &url, &prefix, &id_b]);
		let worker = jobs::spawn_worker(&conn, "webhook-delivery", test_config(&prefix), {
			move |_job: Job, _data: Value, _cancel| async move {
				Err::<(), HandlerError>("endpoint down".into())
			}
		})
		.await
		.unwrap();
		let failed_key = format!("{prefix}:webhook-delivery:failed");
		let mut in_failed: Option<f64> = None;
		for _ in 0..200 {
			in_failed = redis.zscore(&failed_key, &id_b).await.unwrap();
			if in_failed.is_some() {
				break;
			}
			tokio::time::sleep(Duration::from_millis(50)).await;
		}
		worker.shutdown().await;
		let state: HashMap<String, String> = redis
			.hgetall(format!("{prefix}:webhook-delivery:{id_b}"))
			.await
			.unwrap();
		assert!(in_failed.is_some(), "job not failed: {state:?}");
		assert_eq!(state["failedReason"], "endpoint down");
		assert_eq!(state["atm"], "1");
	})
	.await;
}

#[tokio::test]
async fn rust_producer_node_worker() {
	with_prefix(|url, prefix| async move {
		let cmp = "cmp_interop2";
		let conn = RedisConnection::new(url.clone());
		let queue = jobs::open_queue_in::<CampaignJob>(&conn, &prefix, "campaign-send")
			.await
			.unwrap();
		// campaigns-rs's `job_options`.
		let opts = |job_id: String, delay_ms: u64| JobOptions {
			job_id: Some(job_id),
			delay: (delay_ms > 0).then_some(delay_ms),
			attempts: Some(5),
			backoff: Some(jobs::exponential(Duration::from_secs(2))),
			remove_on_complete: Some(jobs::keep(200)),
			remove_on_fail: Some(jobs::keep(500)),
			..Default::default()
		};
		let start = CampaignJob::StartCampaign {
			campaign_id: cmp.into(),
			organization_id: "org_interop".into(),
			api_key_id: Some("api_key_x".into()),
		};
		let batch = |batch_index, fail_once| CampaignJob::SendBatch {
			campaign_id: cmp.into(),
			organization_id: "org_interop".into(),
			batch_index,
			api_key_id: None,
			fail_once,
		};
		queue
			.add(
				"start_campaign",
				start.clone(),
				Some(opts(format!("campaign-start-{cmp}"), 300)),
			)
			.await
			.unwrap();
		queue
			.add(
				"send_batch",
				batch(0, false),
				Some(opts(format!("campaign-send-{cmp}-0"), 0)),
			)
			.await
			.unwrap();
		// Same id again: BullMQ keeps the first job.
		let again = queue
			.add(
				"send_batch",
				batch(0, true),
				Some(opts(format!("campaign-send-{cmp}-0"), 0)),
			)
			.await
			.unwrap();
		assert_eq!(again.id(), format!("campaign-send-{cmp}-0"));
		queue
			.add(
				"send_batch",
				batch(1, true),
				Some(opts(format!("campaign-send-{cmp}-1"), 0)),
			)
			.await
			.unwrap();

		let lines = bun_bg(vec![
			"consume".into(),
			url.clone(),
			prefix.clone(),
			"3".into(),
		])
		.await;
		let by_id: HashMap<String, Value> = lines
			.into_iter()
			.map(|line| (line["id"].as_str().unwrap().to_string(), line))
			.collect();
		assert_eq!(by_id.len(), 3, "{by_id:?}");

		let start_line = &by_id[&format!("campaign-start-{cmp}")];
		assert_eq!(start_line["name"], "start_campaign");
		assert_eq!(start_line["data"], serde_json::to_value(&start).unwrap());
		assert!(
			start_line["waited"].as_u64().unwrap() >= 300,
			"{start_line}"
		);
		// Exactly the options TS writes.
		assert_eq!(
			start_line["opts"],
			json!({
				"delay": 300, "attempts": 5,
				"backoff": {"type": "exponential", "delay": 2000},
				"removeOnComplete": {"count": 200}, "removeOnFail": {"count": 500},
				"jobId": format!("campaign-start-{cmp}"),
			})
		);
		let first = &by_id[&format!("campaign-send-{cmp}-0")];
		assert_eq!(
			first["data"],
			serde_json::to_value(batch(0, false)).unwrap(),
			"dedup kept the first add"
		);
		let retried = &by_id[&format!("campaign-send-{cmp}-1")];
		assert_eq!(
			retried["attemptsMade"], 1,
			"Node retried a Rust-made job with its backoff"
		);
		let job = queue
			.get_job(&format!("campaign-start-{cmp}"))
			.await
			.unwrap()
			.unwrap();
		assert!(job.finished_on().is_some());
		assert_eq!(
			queue
				.get_job_state(&format!("campaign-start-{cmp}"))
				.await
				.unwrap(),
			jobs::JobState::Completed
		);

		// A Rust-made `webhook-retry` delivery, retried by Node's strategy.
		let webhooks = jobs::open_queue_in::<Value>(&conn, &prefix, "webhook-delivery")
			.await
			.unwrap();
		let delivery = JobOptions {
			job_id: Some("whd_rs".into()),
			attempts: Some(7),
			backoff: Some(BackoffStrategy::Custom("webhook-retry".into())),
			remove_on_complete: Some(jobs::keep(500)),
			remove_on_fail: Some(jobs::keep(1000)),
			..Default::default()
		};
		webhooks
			.add("deliver", json!({"deliveryId": "whd_rs"}), Some(delivery))
			.await
			.unwrap();
		let lines = bun_bg(vec![
			"consume-webhook".into(),
			url.clone(),
			prefix.clone(),
			"1".into(),
		])
		.await;
		assert!(
			lines.contains(&json!({"strategy": {"attemptsMade": 1, "type": "webhook-retry"}})),
			"{lines:?}"
		);
		let done = lines.iter().find(|l| l["id"] == "whd_rs").unwrap();
		assert_eq!(done["attemptsMade"], 1);
		assert_eq!(done["data"], json!({"deliveryId": "whd_rs"}));
		assert_eq!(done["opts"]["backoff"]["type"], "webhook-retry");
	})
	.await;
}

/// `removeOnComplete: {count}` written by either side is enforced by the
/// other side's `moveToFinished`.
#[tokio::test]
async fn retention_is_enforced_across_runtimes() {
	with_prefix(|url, prefix| async move {
		let conn = RedisConnection::new(url.clone());
		let mut redis = redis_conn(&url).await;

		// Node-made jobs keeping 2, finished by a Rust worker.
		bun(&["produce-many", &url, &prefix, "keep-node", "6", "n", "2"]);
		let done = Arc::new(Mutex::new(0));
		let worker = jobs::spawn_worker(&conn, "keep-node", test_config(&prefix), {
			let done = done.clone();
			move |_job: Job, _data: Value, _cancel| {
				let done = done.clone();
				async move {
					*done.lock().unwrap() += 1;
					Ok::<(), HandlerError>(())
				}
			}
		})
		.await
		.unwrap();
		until(10, || *done.lock().unwrap() >= 6).await;
		worker.shutdown().await;
		let kept: Vec<String> = redis
			.zrange(format!("{prefix}:keep-node:completed"), 0, -1)
			.await
			.unwrap();
		assert_eq!(kept.len(), 2, "{kept:?}");
		let gone: bool = redis
			.exists(format!("{prefix}:keep-node:n1"))
			.await
			.unwrap();
		assert!(!gone, "trimmed job hash removed too");

		// Rust-made jobs keeping 2, finished by a Node worker.
		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "keep-rust")
			.await
			.unwrap();
		for i in 0..6 {
			let opts = JobOptions {
				job_id: Some(format!("r{i}")),
				attempts: Some(5),
				remove_on_complete: Some(jobs::keep(2)),
				..Default::default()
			};
			queue.add("job", json!({"i": i}), Some(opts)).await.unwrap();
		}
		let lines = bun_bg(vec![
			"work".into(),
			url.clone(),
			prefix.clone(),
			"keep-rust".into(),
			"3".into(),
		])
		.await;
		assert_eq!(lines.len(), 6, "{lines:?}");
		let kept: Vec<String> = redis
			.zrange(format!("{prefix}:keep-rust:completed"), 0, -1)
			.await
			.unwrap();
		assert_eq!(kept.len(), 2, "{kept:?}");

		// Jobs without their own policy fall back to the worker's.
		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "keep-default")
			.await
			.unwrap();
		for i in 0..4 {
			queue.add("job", json!({"i": i}), None).await.unwrap();
		}
		let done = Arc::new(Mutex::new(0));
		let config = WorkerConfig {
			retention: jobs::Retention {
				completed: Some(1),
				failed: None,
			},
			..test_config(&prefix)
		};
		let worker = jobs::spawn_worker(&conn, "keep-default", config, {
			let done = done.clone();
			move |_job: Job, _data: Value, _cancel| {
				let done = done.clone();
				async move {
					*done.lock().unwrap() += 1;
					Ok::<(), HandlerError>(())
				}
			}
		})
		.await
		.unwrap();
		until(10, || *done.lock().unwrap() >= 4).await;
		worker.shutdown().await;
		let kept: u64 = redis
			.zcard(format!("{prefix}:keep-default:completed"))
			.await
			.unwrap();
		assert_eq!(kept, 1);
	})
	.await;
}

/// Node and Rust workers on one queue at once, fed by both producers, with
/// retries crossing runtimes: every job completes exactly once.
#[tokio::test]
async fn node_and_rust_workers_share_a_queue() {
	with_prefix(|url, prefix| async move {
		let conn = RedisConnection::new(url.clone());
		let mut redis = redis_conn(&url).await;
		let node = tokio::spawn(bun_bg(vec![
			"work".into(),
			url.clone(),
			prefix.clone(),
			"mixed".into(),
			"8".into(),
		]));
		let rust_done = Arc::new(Mutex::new(Vec::new()));
		let worker = jobs::spawn_worker(&conn, "mixed", test_config(&prefix), {
			let rust_done = rust_done.clone();
			move |job: Job, data: Value, _cancel| {
				let rust_done = rust_done.clone();
				async move {
					if data["failOnce"] == true && job.attempts_made() == 0 {
						return Err::<(), HandlerError>("interop: fail once".into());
					}
					tokio::time::sleep(Duration::from_millis(20)).await;
					rust_done
						.lock()
						.unwrap()
						.push((job.id().to_string(), job.attempts_made()));
					Ok(())
				}
			}
		})
		.await
		.unwrap();

		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "mixed")
			.await
			.unwrap();
		let producing = tokio::spawn(bun_bg(vec![
			"produce-many".into(),
			url.clone(),
			prefix.clone(),
			"mixed".into(),
			"20".into(),
			"n".into(),
		]));
		for i in 0..20 {
			let opts = JobOptions {
				job_id: Some(format!("r{i}")),
				attempts: Some(5),
				backoff: Some(jobs::exponential(Duration::from_millis(200))),
				delay: (i % 5 == 0).then_some(300),
				..Default::default()
			};
			let data = json!({"i": i, "by": "rust", "failOnce": i % 4 == 0});
			queue.add("job", data, Some(opts)).await.unwrap();
		}
		producing.await.unwrap();

		let node_lines = node.await.unwrap();
		worker.shutdown().await;
		let rust_done = rust_done.lock().unwrap().clone();
		let mut all: Vec<(String, u64)> = node_lines
			.iter()
			.map(|l| {
				(
					l["id"].as_str().unwrap().to_string(),
					l["attemptsMade"].as_u64().unwrap(),
				)
			})
			.chain(rust_done.iter().map(|(id, a)| (id.clone(), u64::from(*a))))
			.collect();
		all.sort();
		let ids: Vec<&String> = all.iter().map(|(id, _)| id).collect();
		let mut unique = ids.clone();
		unique.dedup();
		assert_eq!(ids.len(), 40, "node {node_lines:?} rust {rust_done:?}");
		assert_eq!(unique.len(), 40, "a job completed twice: {ids:?}");
		for (id, attempts) in &all {
			let n: u32 = id[1..].parse().unwrap();
			assert_eq!(*attempts, u64::from(n.is_multiple_of(4)), "{id}");
		}
		assert!(
			!node_lines.is_empty() && !rust_done.is_empty(),
			"both worked"
		);
		let failed: u64 = redis.zcard(format!("{prefix}:mixed:failed")).await.unwrap();
		assert_eq!(failed, 0);
		let completed: u64 = redis
			.zcard(format!("{prefix}:mixed:completed"))
			.await
			.unwrap();
		assert_eq!(completed, 40);
	})
	.await;
}

/// A job whose worker died is put back by the other runtime's stall check
/// and run there, both ways.
#[tokio::test]
async fn stalled_jobs_are_recovered_across_runtimes() {
	with_prefix(|url, prefix| async move {
		let conn = RedisConnection::new(url.clone());

		// Node takes a job and dies; a Rust worker recovers it.
		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "stall-node")
			.await
			.unwrap();
		let opts = JobOptions {
			job_id: Some("s1".into()),
			attempts: Some(5),
			..Default::default()
		};
		queue.add("job", json!({}), Some(opts)).await.unwrap();
		let lines = bun(&["stall", &url, &prefix, "stall-node"]);
		assert_eq!(lines, [json!({"id": "s1", "stalling": true})]);
		assert_eq!(
			queue.get_job_state("s1").await.unwrap(),
			jobs::JobState::Active
		);
		let ran = Arc::new(Mutex::new(Vec::new()));
		let worker = jobs::spawn_worker(&conn, "stall-node", test_config(&prefix), {
			let ran = ran.clone();
			move |job: Job, _data: Value, _cancel| {
				let ran = ran.clone();
				async move {
					ran.lock().unwrap().push(job.id().to_string());
					Ok::<(), HandlerError>(())
				}
			}
		})
		.await
		.unwrap();
		until(10, || !ran.lock().unwrap().is_empty()).await;
		worker.shutdown().await;
		assert_eq!(*ran.lock().unwrap(), ["s1"]);
		let job = queue.get_job("s1").await.unwrap().unwrap();
		assert!(job.finished_on().is_some());

		// Rust takes a job and is abandoned past its grace; Node recovers it.
		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "stall-rust")
			.await
			.unwrap();
		let opts = JobOptions {
			job_id: Some("s2".into()),
			attempts: Some(5),
			..Default::default()
		};
		queue.add("job", json!({}), Some(opts)).await.unwrap();
		let started = Arc::new(Mutex::new(false));
		let config = WorkerConfig {
			shutdown_grace: Duration::from_millis(200),
			..test_config(&prefix)
		};
		let worker = jobs::spawn_worker(&conn, "stall-rust", config, {
			let started = started.clone();
			move |_job: Job, _data: Value, _cancel| {
				let started = started.clone();
				async move {
					*started.lock().unwrap() = true;
					std::future::pending::<()>().await;
					Ok::<(), HandlerError>(())
				}
			}
		})
		.await
		.unwrap();
		until(10, || *started.lock().unwrap()).await;
		worker.shutdown().await;
		let lines = bun_bg(vec![
			"work".into(),
			url.clone(),
			prefix.clone(),
			"stall-rust".into(),
			"5".into(),
		])
		.await;
		assert_eq!(
			lines,
			[json!({"id": "s2", "attemptsMade": 0, "by": "node"})],
			"Node recovered the abandoned job"
		);
	})
	.await;
}

/// A job that stalls more than allowed is failed into the `failed` set.
#[tokio::test]
async fn jobs_failed_by_the_stall_check_are_listed_as_failed() {
	with_prefix(|url, prefix| async move {
		let conn = RedisConnection::new(url.clone());
		let queue = jobs::open_queue_in::<Value>(&conn, &prefix, "campaign-send")
			.await
			.unwrap();
		let opts = JobOptions {
			job_id: Some("stalled-1".into()),
			attempts: Some(5),
			..Default::default()
		};
		queue
			.add("send_batch", json!({}), Some(opts))
			.await
			.unwrap();
		// As if a worker claimed it, stalled once already, and died
		// (active, no lock).
		let mut redis = redis_conn(&url).await;
		let base = format!("{prefix}:campaign-send");
		let _: () = redis
			.lrem(format!("{base}:wait"), 0, "stalled-1")
			.await
			.unwrap();
		let _: () = redis
			.rpush(format!("{base}:active"), "stalled-1")
			.await
			.unwrap();
		let _: () = redis
			.hset(format!("{base}:stalled-1"), "stc", 1)
			.await
			.unwrap();

		let worker = jobs::spawn_worker(&conn, "campaign-send", test_config(&prefix), {
			move |_job: Job, _data: Value, _cancel| async move { Ok::<(), HandlerError>(()) }
		})
		.await
		.unwrap();
		let mut score: Option<f64> = None;
		for _ in 0..100 {
			score = redis
				.zscore(format!("{base}:failed"), "stalled-1")
				.await
				.unwrap();
			if score.is_some() {
				break;
			}
			tokio::time::sleep(Duration::from_millis(50)).await;
		}
		worker.shutdown().await;
		assert!(score.is_some(), "stall-failed job not in the failed set");
		let reason: String = redis
			.hget(format!("{base}:stalled-1"), "failedReason")
			.await
			.unwrap();
		assert_eq!(reason, "job stalled more than allowable limit");
	})
	.await;
}
