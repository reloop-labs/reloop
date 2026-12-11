//! `dispatchWebhookEvent` (`lib/webhook-dispatcher.ts`): persist the event
//! once, find the organization's active webhooks subscribed to its type,
//! apply each webhook's filters, insert one `pending` delivery per webhook
//! and queue it.

use std::time::Duration;

use futures_util::future::join_all;
use reloop_service::cache::Redis;
use reloop_webhook_delivery::{
	retry::resolve_webhook_max_attempts,
	settings::{
		WebhookFilteringOptions, apply_webhook_filters, is_webhook_rate_limited,
		matches_webhook_filters, rate_limit_delay_ms,
	},
};
use serde_json::{Map, Value};

use super::{
	Deps,
	store::{self, NewDelivery, SubscribedWebhook},
};

/// What to dispatch.
#[derive(Debug, Clone)]
pub struct DispatchInput {
	/// e.g. `email.delivered`.
	pub event_type: String,
	/// `envelope.data`.
	pub data: Map<String, Value>,
	/// The organization whose webhooks receive it. Callers take it from the
	/// database row the event is about, never from the bus payload alone.
	pub organization_id: String,
	/// `email` | `kumomta` | `manual` | `domain` | ...
	pub source: &'static str,
	/// Dedupes fan-out of the same occurrence; `None` always dispatches.
	pub idempotency_key: Option<String>,
	pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchOutcome {
	pub event_id: Option<String>,
	pub delivery_count: usize,
}

const NONE: DispatchOutcome = DispatchOutcome {
	event_id: None,
	delivery_count: 0,
};

pub async fn dispatch(deps: &Deps, input: DispatchInput) -> DispatchOutcome {
	if input.organization_id.is_empty() {
		tracing::warn!(event_type = %input.event_type, "webhook dispatch skipped: missing organizationId");
		return NONE;
	}

	// 1. The event, once per idempotency key.
	let (event_id, inserted) = match store::insert_event(
		&deps.db,
		&input.event_type,
		&input.data,
		input.source,
		input.idempotency_key.as_deref(),
		&input.organization_id,
		input.user_id.as_deref(),
	)
	.await
	{
		Ok(result) => result,
		Err(error) => {
			tracing::error!(
				event_type = %input.event_type,
				organization_id = %input.organization_id,
				error = %error,
				"failed to create webhook event"
			);
			return NONE;
		}
	};
	if !inserted {
		tracing::info!(event_id = %event_id, event_type = %input.event_type, "webhook event already dispatched (idempotent skip)");
		return DispatchOutcome {
			event_id: Some(event_id),
			delivery_count: 0,
		};
	}

	// 2. Subscribed webhooks of this organization.
	let webhooks =
		match store::subscribed_webhooks(&deps.db, &input.organization_id, &input.event_type).await
		{
			Ok(webhooks) => webhooks,
			Err(error) => {
				tracing::error!(event_id = %event_id, error = %error, "failed to load subscribed webhooks");
				return DispatchOutcome {
					event_id: Some(event_id),
					delivery_count: 0,
				};
			}
		};
	if webhooks.is_empty() {
		tracing::debug!(event_id = %event_id, event_type = %input.event_type, "no webhooks subscribed to this event");
		return DispatchOutcome {
			event_id: Some(event_id),
			delivery_count: 0,
		};
	}

	// 3. One delivery per webhook, queued.
	let results = join_all(
		webhooks
			.iter()
			.map(|hook| deliver_to(deps, hook, &input, &event_id)),
	)
	.await;
	DispatchOutcome {
		event_id: Some(event_id),
		delivery_count: results.into_iter().filter(|queued| *queued).count(),
	}
}

/// Inserts and queues one delivery. Returns whether a delivery was queued.
async fn deliver_to(
	deps: &Deps,
	hook: &SubscribedWebhook,
	input: &DispatchInput,
	event_id: &str,
) -> bool {
	let filtering = match parse_filtering(hook.filtering_options.as_ref()) {
		Ok(filtering) => filtering,
		Err(()) => {
			// Fail closed: `excludeFields` may exist to keep personal data out
			// of this endpoint, so an unreadable filter must not send it all.
			tracing::error!(webhook_id = %hook.id, event_id, "webhook filtering_options is malformed; delivery skipped");
			return false;
		}
	};
	if !matches_webhook_filters(&input.data, filtering.as_ref()) {
		tracing::info!(webhook_id = %hook.id, event_id, "webhook filtered out by matchConditions");
		return false;
	}
	let event_data = apply_webhook_filters(&input.data, filtering.as_ref());
	let max_attempts = resolve_webhook_max_attempts(Some(f64::from(hook.max_retries)));
	let delay_ms = outbound_rate_limit_delay_ms(&deps.redis, hook).await;
	let next_retry_at =
		(delay_ms > 0).then(|| store::now_ms() + chrono::Duration::milliseconds(delay_ms as i64));

	let delivery_id = store::new_id("whde");
	if let Err(error) = store::insert_delivery(
		&deps.db,
		NewDelivery {
			id: &delivery_id,
			webhook_id: &hook.id,
			webhook_event_id: event_id,
			event_type: &input.event_type,
			event_data: &event_data,
			request_url: &hook.url,
			max_attempts: max_attempts as i32,
			next_retry_at,
		},
	)
	.await
	{
		tracing::error!(webhook_id = %hook.id, event_id, error = %error, "failed to insert webhook delivery");
		return false;
	}
	if let Err(error) = deps
		.queue
		.enqueue(&delivery_id, max_attempts, delay_ms)
		.await
	{
		// The row stays `pending`; the sweeper queues it within minutes.
		tracing::error!(
			delivery_id = %delivery_id, webhook_id = %hook.id, error = format!("{error:#}"),
			"couldn't queue webhook delivery; the sweeper will retry"
		);
		return false;
	}
	tracing::info!(
		delivery_id = %delivery_id, webhook_id = %hook.id, event_type = %input.event_type,
		event_id, max_attempts, delay_ms, "enqueued webhook delivery"
	);
	true
}

/// `filtering_options`: absent or null is "no filters"; anything that does
/// not decode is an error.
pub fn parse_filtering(raw: Option<&Value>) -> Result<Option<WebhookFilteringOptions>, ()> {
	match raw {
		None | Some(Value::Null) => Ok(None),
		Some(value) => serde_json::from_value(value.clone())
			.map(Some)
			.map_err(|_| ()),
	}
}

/// Redis calls of the outbound rate limit get this long before failing open.
const RATE_LIMIT_DEADLINE: Duration = Duration::from_millis(500);

/// `outboundRateLimitDelayMs`: fixed one-minute window per webhook
/// (`reloop:webhook-out:<id>:<minute>`, shared with TS). Returns the delay
/// before the first attempt when the window is full. Fails open.
pub async fn outbound_rate_limit_delay_ms(redis: &Redis, hook: &SubscribedWebhook) -> u64 {
	if !hook.rate_limit_enabled {
		return 0;
	}
	let bucket = chrono::Utc::now().timestamp_millis() / 60_000;
	let key = format!("reloop:webhook-out:{}:{bucket}", hook.id);
	let check = async {
		let count = redis.incr(&key).await?;
		if count == 1 {
			redis.expire(&key, 65).await?;
		}
		if !is_webhook_rate_limited(
			count.max(0) as u64,
			Some(f64::from(hook.max_requests_per_minute)),
		) {
			return Ok::<u64, redis::RedisError>(0);
		}
		let ttl = redis.ttl(&key).await?;
		Ok(rate_limit_delay_ms(ttl as f64))
	};
	match tokio::time::timeout(RATE_LIMIT_DEADLINE, check).await {
		Ok(Ok(delay)) => delay,
		Ok(Err(error)) => {
			tracing::warn!(webhook_id = %hook.id, error = %error, "webhook rate-limit check failed; allowing delivery");
			0
		}
		Err(_) => {
			tracing::warn!(webhook_id = %hook.id, "webhook rate-limit check timed out; allowing delivery");
			0
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn filtering_options_parse_or_fail_closed() {
		assert_eq!(parse_filtering(None), Ok(None));
		assert_eq!(parse_filtering(Some(&Value::Null)), Ok(None));
		let parsed = parse_filtering(Some(&json!({"excludeFields": ["to"]})))
			.unwrap()
			.unwrap();
		assert_eq!(parsed.exclude_fields, Some(vec!["to".to_string()]));
		assert!(parse_filtering(Some(&json!({"excludeFields": "to"}))).is_err());
		assert!(parse_filtering(Some(&json!([1, 2]))).is_err());
	}
}
