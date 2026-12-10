//! Logging: `tracing` to stdout (JSON in production), plus an OTLP/HTTP JSON
//! log drain when `OTEL_EXPORTER_OTLP_ENDPOINT` is set. The drain sends what
//! evlog's OTLP drain sends (`POST <endpoint>/v1/logs`, the event as a JSON
//! string body, `service.name` on the resource), so logs from Rust and Bun
//! services land side by side.

use std::{collections::HashMap, sync::Arc, time::Duration};

use chrono::Utc;
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc};
use tracing::{Event, Level, Subscriber, field::Field};
use tracing_subscriber::{EnvFilter, Layer, layer::Context, prelude::*};

use crate::config::{env_opt, is_production, node_env};

const BATCH_SIZE: usize = 100;
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
const QUEUE_CAPACITY: usize = 10_000;
/// The drain's own HTTP client must not feed events back into the drain.
const SKIPPED_TARGETS: &[&str] = &["hyper", "reqwest", "h2", "rustls", "tower"];

/// Flushes buffered OTLP logs on shutdown.
pub struct TelemetryGuard {
	shutdown: Option<(Arc<Notify>, tokio::task::JoinHandle<()>)>,
}

impl TelemetryGuard {
	pub async fn shutdown(self) {
		if let Some((notify, task)) = self.shutdown {
			notify.notify_one();
			let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
		}
	}
}

/// Parses `OTEL_EXPORTER_OTLP_HEADERS` (`k=v,k2=v2`, optionally URL-encoded).
pub fn parse_otlp_headers(raw: &str) -> HashMap<String, String> {
	let decoded = percent_encoding::percent_decode_str(raw).decode_utf8_lossy();
	decoded
		.split(',')
		.filter_map(|pair| {
			let (key, value) = pair.split_once('=')?;
			let (key, value) = (key.trim(), value.trim());
			(!key.is_empty() && !value.is_empty()).then(|| (key.to_string(), value.to_string()))
		})
		.collect()
}

/// Initializes logging for `service`. Call once, inside the Tokio runtime.
pub fn init(service: &'static str) -> TelemetryGuard {
	let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
		EnvFilter::new("info,hyper=warn,reqwest=warn,h2=warn,rustls=warn,sqlx=warn,aws_config=warn,aws_smithy_runtime=warn")
	});
	let stdout = if is_production() {
		tracing_subscriber::fmt::layer()
			.json()
			.flatten_event(true)
			.boxed()
	} else {
		tracing_subscriber::fmt::layer().compact().boxed()
	};

	let mut guard = TelemetryGuard { shutdown: None };
	let otlp = env_opt("OTEL_EXPORTER_OTLP_ENDPOINT").map(|endpoint| {
		let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
		let notify = Arc::new(Notify::new());
		let headers = env_opt("OTEL_EXPORTER_OTLP_HEADERS")
			.map(|raw| parse_otlp_headers(&raw))
			.unwrap_or_default();
		let task = tokio::spawn(drain(endpoint, headers, service, rx, notify.clone()));
		guard.shutdown = Some((notify, task));
		OtlpLayer { tx, service }
	});

	tracing_subscriber::registry()
		.with(filter)
		.with(stdout)
		.with(otlp)
		.init();
	guard
}

struct Record {
	level: Level,
	time_unix_nano: i64,
	event: Map<String, Value>,
}

struct OtlpLayer {
	tx: mpsc::Sender<Record>,
	service: &'static str,
}

struct JsonVisitor<'a>(&'a mut Map<String, Value>);

impl tracing::field::Visit for JsonVisitor<'_> {
	fn record_str(&mut self, field: &Field, value: &str) {
		self.0.insert(field.name().to_string(), Value::from(value));
	}
	fn record_i64(&mut self, field: &Field, value: i64) {
		self.0.insert(field.name().to_string(), Value::from(value));
	}
	fn record_u64(&mut self, field: &Field, value: u64) {
		self.0.insert(field.name().to_string(), Value::from(value));
	}
	fn record_f64(&mut self, field: &Field, value: f64) {
		self.0.insert(field.name().to_string(), Value::from(value));
	}
	fn record_bool(&mut self, field: &Field, value: bool) {
		self.0.insert(field.name().to_string(), Value::from(value));
	}
	fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
		self.0
			.insert(field.name().to_string(), Value::from(format!("{value:?}")));
	}
}

impl<S: Subscriber> Layer<S> for OtlpLayer {
	fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
		let meta = event.metadata();
		if SKIPPED_TARGETS.iter().any(|t| meta.target().starts_with(t)) {
			return;
		}
		let now = Utc::now();
		let mut fields = Map::new();
		fields.insert("timestamp".into(), Value::from(now.to_rfc3339()));
		fields.insert("level".into(), Value::from(level_name(*meta.level())));
		fields.insert("service".into(), Value::from(self.service));
		fields.insert("environment".into(), Value::from(node_env()));
		event.record(&mut JsonVisitor(&mut fields));
		// Drop rather than block when the collector is unreachable.
		let _ = self.tx.try_send(Record {
			level: *meta.level(),
			time_unix_nano: now.timestamp_nanos_opt().unwrap_or_default(),
			event: fields,
		});
	}
}

fn level_name(level: Level) -> &'static str {
	match level {
		Level::ERROR => "error",
		Level::WARN => "warn",
		Level::INFO => "info",
		_ => "debug",
	}
}

fn severity(level: Level) -> (u8, &'static str) {
	match level {
		Level::ERROR => (17, "ERROR"),
		Level::WARN => (13, "WARN"),
		Level::INFO => (9, "INFO"),
		_ => (5, "DEBUG"),
	}
}

fn payload(service: &str, records: &[Record]) -> Value {
	let log_records: Vec<Value> = records
		.iter()
		.map(|record| {
			let (number, text) = severity(record.level);
			json!({
				"timeUnixNano": record.time_unix_nano.to_string(),
				"severityNumber": number,
				"severityText": text,
				"body": { "stringValue": Value::Object(record.event.clone()).to_string() },
			})
		})
		.collect();
	json!({
		"resourceLogs": [{
			"resource": { "attributes": [
				{ "key": "service.name", "value": { "stringValue": service } },
				{ "key": "deployment.environment", "value": { "stringValue": node_env() } },
			]},
			"scopeLogs": [{ "scope": { "name": "reloop-service" }, "logRecords": log_records }],
		}]
	})
}

async fn drain(
	endpoint: String,
	headers: HashMap<String, String>,
	service: &'static str,
	mut rx: mpsc::Receiver<Record>,
	shutdown: Arc<Notify>,
) {
	let url = format!("{}/v1/logs", endpoint.trim_end_matches('/'));
	let http = reqwest::Client::builder()
		.timeout(Duration::from_secs(10))
		.build()
		.unwrap_or_default();
	let send = |batch: Vec<Record>| {
		let mut request = http.post(&url).json(&payload(service, &batch));
		for (key, value) in &headers {
			request = request.header(key, value);
		}
		async move {
			if let Err(error) = request.send().await.and_then(|r| r.error_for_status()) {
				eprintln!("OTLP log export failed: {error}");
			}
		}
	};

	let mut batch = Vec::with_capacity(BATCH_SIZE);
	let mut ticker = tokio::time::interval(FLUSH_INTERVAL);
	loop {
		tokio::select! {
			Some(record) = rx.recv() => {
				batch.push(record);
				if batch.len() >= BATCH_SIZE {
					send(std::mem::take(&mut batch)).await;
				}
			}
			_ = ticker.tick() => {
				if !batch.is_empty() {
					send(std::mem::take(&mut batch)).await;
				}
			}
			() = shutdown.notified() => {
				while let Ok(record) = rx.try_recv() {
					batch.push(record);
				}
				if !batch.is_empty() {
					send(batch).await;
				}
				return;
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_otlp_headers() {
		let headers = parse_otlp_headers("signoz-access-token%3Dabc,x=1,bad");
		assert_eq!(
			headers.get("signoz-access-token").map(String::as_str),
			Some("abc")
		);
		assert_eq!(headers.get("x").map(String::as_str), Some("1"));
		assert_eq!(headers.len(), 2);
	}
}
