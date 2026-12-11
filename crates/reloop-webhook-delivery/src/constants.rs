//! Names and limits shared with `packages/webhook-delivery/src/constants.ts`.
//! The queue names are what the TypeScript `workflow` worker reads, so keep
//! them spelled exactly the same.

use std::time::Duration;

/// BullMQ queue name for outbound webhook HTTP delivery.
pub const WEBHOOK_DELIVERY_QUEUE: &str = "webhook-delivery-queue";

/// BullMQ job name.
pub const WEBHOOK_DELIVERY_JOB: &str = "deliver-webhook";

/// NATS queue group so only one workflow replica fans out each event.
pub const WEBHOOK_DISPATCHER_QUEUE_GROUP: &str = "webhook-dispatcher";

/// Custom BullMQ backoff type for the documented retry schedule.
pub const WEBHOOK_RETRY_BACKOFF_TYPE: &str = "webhook-retry";

/// Default max delivery attempts (including the first).
pub const WEBHOOK_MAX_ATTEMPTS: u32 = 7;

/// Consecutive *terminal* delivery failures before an endpoint is disabled.
pub const WEBHOOK_DISABLE_AFTER_CONSECUTIVE_FAILURES: u32 = 10;

/// Outbound HTTP timeout for customer endpoints (whole exchange).
pub const WEBHOOK_HTTP_TIMEOUT: Duration = Duration::from_millis(10_000);

/// Stored response bodies are truncated to this many characters.
pub const WEBHOOK_RESPONSE_BODY_MAX_CHARS: usize = 8_192;

pub const WEBHOOK_USER_AGENT: &str = "Reloop-Webhooks/1.0";

pub const HEADER_SIGNATURE: &str = "Reloop-Signature";
pub const HEADER_TIMESTAMP: &str = "Reloop-Timestamp";
pub const HEADER_ID: &str = "Reloop-Id";

/// Headers customers may not set through `customHeaders`, lowercase. The
/// signature, content type and routing headers must stay ours.
pub const RESERVED_HEADER_NAMES: &[&str] = &[
	"content-type",
	"content-length",
	"host",
	"user-agent",
	"reloop-signature",
	"reloop-timestamp",
	"reloop-id",
	// legacy / common overrides
	"x-webhook-signature",
	"x-webhook-timestamp",
	"authorization",
];

/// Whether `name` is a reserved header, ignoring case.
pub fn is_reserved_header(name: &str) -> bool {
	RESERVED_HEADER_NAMES
		.iter()
		.any(|reserved| reserved.eq_ignore_ascii_case(name))
}
