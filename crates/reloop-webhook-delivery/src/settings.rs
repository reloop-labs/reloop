//! Per-webhook filters and the outbound rate limit, a port of
//! `packages/webhook-delivery/src/settings.ts`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Stored in `webhook.filtering_options`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookFilteringOptions {
	/// Top-level keys removed from `envelope.data` before delivery.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub exclude_fields: Option<Vec<String>>,
	/// Deliver only when every listed key equals the value (shallow).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub match_conditions: Option<Map<String, Value>>,
}

/// JavaScript `===` on JSON values: primitives by value, objects and arrays
/// never (they would be different references).
fn strict_equals(a: &Value, b: &Value) -> bool {
	match (a, b) {
		(Value::Null, Value::Null) => true,
		(Value::Bool(a), Value::Bool(b)) => a == b,
		(Value::String(a), Value::String(b)) => a == b,
		(Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
		_ => false,
	}
}

/// `matchesWebhookFilters`: true when `data` satisfies every match
/// condition (or there are none).
pub fn matches_webhook_filters(
	data: &Map<String, Value>,
	options: Option<&WebhookFilteringOptions>,
) -> bool {
	let Some(conditions) = options.and_then(|o| o.match_conditions.as_ref()) else {
		return true;
	};
	conditions.iter().all(|(key, expected)| {
		data.get(key)
			.is_some_and(|actual| strict_equals(actual, expected))
	})
}

/// `applyWebhookFilters`: `data` without the excluded fields.
pub fn apply_webhook_filters(
	data: &Map<String, Value>,
	options: Option<&WebhookFilteringOptions>,
) -> Map<String, Value> {
	let mut out = data.clone();
	if let Some(exclude) = options.and_then(|o| o.exclude_fields.as_ref()) {
		for field in exclude {
			out.shift_remove(field);
		}
	}
	out
}

/// Outbound requests per minute when a webhook sets no valid limit.
pub const DEFAULT_MAX_REQUESTS_PER_MINUTE: u64 = 60;

/// `isWebhookRateLimited`: whether this request (the window's count after
/// incrementing) is over the per-minute cap.
pub fn is_webhook_rate_limited(count: u64, max_requests_per_minute: Option<f64>) -> bool {
	let max = match max_requests_per_minute {
		Some(n) if n.is_finite() && n > 0.0 => n.floor() as u64,
		_ => DEFAULT_MAX_REQUESTS_PER_MINUTE,
	};
	count > max
}

/// `rateLimitDelayMs`: how long to delay a rate-limited delivery, from the
/// window key's TTL in seconds (at least one second, a minute when unknown).
pub fn rate_limit_delay_ms(ttl_seconds: f64) -> u64 {
	if !ttl_seconds.is_finite() || ttl_seconds <= 0.0 {
		return 60_000;
	}
	(ttl_seconds.ceil() as u64 * 1_000).max(1_000)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn map(value: Value) -> Map<String, Value> {
		match value {
			Value::Object(map) => map,
			_ => unreachable!(),
		}
	}

	#[test]
	fn filters_like_typescript() {
		let data = map(json!({"status": "sent", "n": 1, "obj": {}, "nil": null, "drop": 1}));
		let options: WebhookFilteringOptions = serde_json::from_value(json!({
			"excludeFields": ["drop", "missing"],
			"matchConditions": {"status": "sent", "n": 1.0, "nil": null},
		}))
		.unwrap();
		assert!(matches_webhook_filters(&data, Some(&options)));
		assert!(matches_webhook_filters(&data, None));
		let object_condition = WebhookFilteringOptions {
			match_conditions: Some(map(json!({"obj": {}}))),
			..Default::default()
		};
		assert!(!matches_webhook_filters(&data, Some(&object_condition)));
		let missing = WebhookFilteringOptions {
			match_conditions: Some(map(json!({"other": null}))),
			..Default::default()
		};
		assert!(!matches_webhook_filters(&data, Some(&missing)));
		assert_eq!(
			Value::Object(apply_webhook_filters(&data, Some(&options))),
			json!({"status": "sent", "n": 1, "obj": {}, "nil": null})
		);
	}

	#[test]
	fn rate_limit_helpers() {
		assert!(!is_webhook_rate_limited(60, None));
		assert!(is_webhook_rate_limited(61, None));
		assert!(is_webhook_rate_limited(11, Some(10.7)));
		assert!(is_webhook_rate_limited(61, Some(-1.0)));
		assert_eq!(rate_limit_delay_ms(0.0), 60_000);
		assert_eq!(rate_limit_delay_ms(f64::NAN), 60_000);
		assert_eq!(rate_limit_delay_ms(0.2), 1_000);
		assert_eq!(rate_limit_delay_ms(12.5), 13_000);
	}
}
