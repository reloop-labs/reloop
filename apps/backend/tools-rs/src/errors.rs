//! Errors shared by several tools (`src/error/tools.error-response.ts`,
//! `lib/fanout.ts`, the rate limiters). Clients match on these messages, so
//! keep them stable. Errors only one tool returns live in that tool's route
//! module (`routes/tools/<tool>/errors.rs`), so parallel ports don't collide
//! here.

use reloop_dns::BudgetError;
use reloop_service::ApiError;

use crate::config::limits::MAX_INPUT_LENGTH;

pub fn input_too_long() -> ApiError {
	ApiError::new(400, "Input too long")
		.why(format!(
			"An email address cannot exceed {MAX_INPUT_LENGTH} characters."
		))
		.fix("Check the value you sent — it looks like more than a single address.")
}

pub fn empty_input() -> ApiError {
	ApiError::new(400, "No address provided")
		.why("The request did not include an email address or domain to check.")
		.fix(r#"Send {"email": "you@example.com"} in the request body."#)
}

pub fn blocklist_empty_input() -> ApiError {
	ApiError::new(400, "No target provided")
		.why("The request did not include a domain or IP address to check.")
		.fix(r#"Send {"target": "203.0.113.10"} or {"target": "example.com"} as JSON."#)
}

pub fn blocklist_invalid_target() -> ApiError {
	ApiError::new(400, "Invalid domain or IP")
		.why("The value was not an IPv4 address, IPv6 address, or a domain with a dot.")
		.fix("Enter a host like example.com, an IPv4 address, or an IPv6 address.")
}

pub fn bimi_empty_input() -> ApiError {
	ApiError::new(400, "No domain provided")
		.why("The request did not include a domain to look up BIMI for.")
		.fix(
			r#"Send {"domain": "example.com"} as JSON, or GET /api/tools/v1/bimi-check?domain=example.com"#,
		)
}

pub fn bimi_invalid_domain() -> ApiError {
	ApiError::new(400, "Invalid domain")
		.why("The value was not a domain name with a dot.")
		.fix("Enter a host like example.com — not an IP address or a URL path.")
}

pub fn bimi_domain_not_found(domain: &str) -> ApiError {
	ApiError::new(404, "Domain not found")
		.why(format!(
			"{domain} does not exist in DNS, so it has no BIMI or DMARC records."
		))
		.fix("Check the spelling, or enter the domain you send mail from.")
}

pub fn bimi_lookup_failed() -> ApiError {
	ApiError::new(503, "DNS lookup failed")
		.why("The DNS servers did not answer the BIMI lookup in time, so we can't say whether a record exists.")
		.fix("Try again in a moment.")
}

pub fn domain_reputation_empty_input() -> ApiError {
	ApiError::new(400, "No domain provided")
		.why("The request did not include a domain to check reputation for.")
		.fix(r#"Send {"domain": "example.com"} as JSON, or GET /api/tools/v1/domain-reputation?domain=example.com"#)
}

pub fn domain_reputation_invalid_domain() -> ApiError {
	ApiError::new(400, "Invalid domain")
		.why("The value was not a valid domain name.")
		.fix(
			"Enter a valid root or sending domain like example.com — without protocol or path prefixes.",
		)
}

/// 503 from a global budget (`busyError` in `lib/fanout.ts`). Use as
/// `budget.charge(cost).await.map_err(errors::busy)?`.
pub fn busy(error: BudgetError) -> ApiError {
	let (why, retry_after) = match error {
		BudgetError::Exhausted { retry_after } => (
			"This free tool has reached its global usage limit for now.",
			retry_after,
		),
		BudgetError::Unavailable => ("The usage budget for this tool cannot be checked.", 60),
	};
	ApiError::new(503, "This tool is busy right now")
		.why(why)
		.fix(format!("Try again in {retry_after} second(s)."))
}

/// 503 when every batch slot is taken (`maxConcurrentBatchJobs`).
pub fn batch_busy() -> ApiError {
	ApiError::new(503, "Batch checks are busy")
		.why("Too many batch checks are running right now.")
		.fix("Try again in a minute.")
}

/// 429 from a per-IP tier (`middleware/rate-limit.ts`).
pub fn too_many_requests(max: i64, window_seconds: i64, retry_after: i64, unit: &str) -> ApiError {
	ApiError::new(429, "Too many requests")
		.why(format!(
			"This endpoint allows {max} {unit} per {window_seconds}s from one IP address."
		))
		.fix(format!("Wait {retry_after} second(s) before retrying."))
}

/// 413 for an anonymous inject body over the cap.
pub fn message_too_large(max_bytes: usize) -> ApiError {
	ApiError::new(413, "Message too large")
		.why(format!(
			"This endpoint accepts up to {} MB.",
			max_bytes.div_ceil(1024 * 1024)
		))
		.fix("Send the test email to the tester address instead.")
}

/// Placeholder for routes not ported yet (phase 1 replaces every use).
pub fn not_implemented() -> ApiError {
	ApiError::new(501, "Not implemented yet")
		.why("This tool is being ported to the Rust service and is not available in this build.")
		.fix("Use the TypeScript tools service until this endpoint ships.")
}
