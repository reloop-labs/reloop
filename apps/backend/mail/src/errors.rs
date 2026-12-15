//! This service's errors, a port of `lib/errors.ts` (`MailErrors`,
//! `AuthErrors`, `RateLimitErrors`): same statuses, messages, `why` and
//! `fix`. Every `createError({...})` in the TS is an [`ApiError`] here;
//! errors a module throws inline (outbound guard, suppressions, ...) live in
//! that module, next to the code that throws them, as in TS. Helpers the
//! TS defined but never threw (`AuthErrors.*`, `emailNotFound`,
//! `attachmentNotFound`, `invalidTrackingUrl`,
//! `undeliverableRecipientDomain`) are not ported.
//!
//! The pipeline also needs the TS's internal signals, which are not client
//! errors: [`SendError`] carries them next to the client-facing
//! [`ApiError`]s (see `IdempotentReplayError`, `KumoOutcomeUnknownError`,
//! `isTransmissionOutcomeUnknown` and `toBatchItemError` in TS).

use reloop_send::ensure_sending_domain_verified::blocked_detail;
use reloop_service::ApiError;

/// JS `Number.prototype.toFixed(digits)` for the non-negative sizes these
/// messages format (an exact half rounds up, as in JS; Rust's `{:.2}`
/// rounds it to even).
pub fn js_to_fixed(value: f64, digits: usize) -> String {
	let scale = 10f64.powi(digits as i32);
	let scaled = value * scale;
	if scaled.is_finite() && scaled - scaled.floor() == 0.5 {
		return format!("{:.*}", digits, (scaled.floor() + 1.0) / scale);
	}
	format!("{value:.digits$}")
}

/// `1 MB` = 1024 × 1024 bytes, as the TS divides.
fn megabytes(bytes: i64) -> f64 {
	bytes as f64 / (1024.0 * 1024.0)
}

fn plural(n: i64, word: &str) -> String {
	if n == 1 {
		format!("{n} {word}")
	} else {
		format!("{n} {word}s")
	}
}

// ─── MailErrors ──────────────────────────────────────────────────────────

pub fn domain_not_found(domain_name: &str) -> ApiError {
	ApiError::new(404, "Domain not found")
		.why(format!(
			"The domain {domain_name} was not found or is not authorized for your organization"
		))
		.fix("Ensure the domain is registered and verified in your dashboard")
}

pub fn dns_health_error(domain_name: &str, reason: &str) -> ApiError {
	let detail = format!(
		"Email was not sent. {domain_name} failed DNS verification. {reason}. The domain status is now failed."
	);
	ApiError::new(400, detail.clone()).why(detail).fix(
		"Update the DNS records at your provider, verify the domain in the dashboard, then send again.",
	)
}

pub fn dns_lookup_failed(domain_name: &str) -> ApiError {
	let detail = format!(
		"Email was not sent. DNS for {domain_name} could not be checked just now, so the message was not accepted."
	);
	ApiError::new(503, detail.clone()).why(detail).fix(
		"Retry in a moment. If this keeps happening, confirm the domain's DNS records are still published.",
	)
}

pub fn sending_disabled(domain_name: &str) -> ApiError {
	let detail = format!("Email was not sent. Sending is turned off for {domain_name}.");
	ApiError::new(400, detail.clone()).why(detail).fix(
		"Enable sending on this domain in the dashboard, publish the SPF, DKIM, and DMARC records, then try again.",
	)
}

pub fn domain_suspended(domain_name: &str) -> ApiError {
	let detail = format!("Email was not sent. {domain_name} is suspended.");
	ApiError::new(400, detail.clone())
		.why(detail)
		.fix("Contact support if this domain should be allowed to send.")
}

pub fn domain_blocked(domain_name: &str, message: Option<&str>) -> ApiError {
	let detail = blocked_detail(domain_name, message);
	ApiError::new(403, detail.clone())
		.why(detail)
		.fix("Contact support to review the block on this domain.")
}

pub fn invalid_from_address(from: &str) -> ApiError {
	ApiError::new(400, "Invalid sender address")
		.why(format!("The address '{from}' is not a valid email format"))
		.fix("Provide a valid email address in the 'from' field (e.g., user@example.com)")
}

pub fn api_key_address_not_allowed(address: &str) -> ApiError {
	ApiError::new(403, "API key is not allowed to send from this address")
		.why(format!(
			"This API key is restricted to specific domains or addresses, and {address} is not one of them"
		))
		.fix(
			"Send from an address the key allows, or use a key with access to this domain or address",
		)
}

/// An internal caller named an API key via `x-reloop-api-key-id` that does
/// not belong to the request's organization or can no longer be used. Fail
/// closed: never fall back to an unscoped system send.
pub fn delegated_api_key_invalid() -> ApiError {
	ApiError::new(403, "API key is not allowed to send for this organization")
		.why("The API key this send was made on behalf of does not belong to the organization, or it was disabled, deleted or has expired")
		.fix("Use an active API key from this organization")
}

/// `from` must name exactly one mailbox (RFC 5322 section 3.6.2).
pub fn multiple_from_addresses(from: &str) -> ApiError {
	ApiError::new(400, "Invalid sender address")
		.why(format!(
			"The 'from' field must contain exactly one address, but '{from}' contains a list, a group or an address in the display name"
		))
		.fix("Send from a single address, e.g. 'Your Name <you@example.com>'")
}

pub fn template_slug_not_found(slug: &str) -> ApiError {
	ApiError::new(404, "Template not found")
		.why(format!(
			"No template with slug \"{slug}\" exists in your organization"
		))
		.fix("Verify the template slug; it is shown under the template name in the dashboard")
}

pub fn template_ref_required() -> ApiError {
	ApiError::new(400, "Template id or slug is required")
		.why("The 'template' object has neither 'id' nor 'slug'")
		.fix("Pass template.id or template.slug")
}

pub fn template_not_found(template_id: &str) -> ApiError {
	ApiError::new(404, "Template not found")
		.why(format!(
			"The template with ID {template_id} was not found or is not authorized for your organization"
		))
		.fix("Verify the template ID and ensure it exists and is not deleted")
}

/// Preserves 413 so callers can tell "too large" apart from MTA outages.
pub fn kumo_mta_error(status: u16, body: &str) -> ApiError {
	if status == 413 {
		return ApiError::new(413, "Email too large")
			.why(format!(
				"KumoMTA rejected the request as too large (413): {body}"
			))
			.fix("Reduce attachment size or HTML body, or upgrade your plan for a larger attachment limit, then send again");
	}
	ApiError::new(500, "Failed to transmit email")
		.why(format!(
			"KumoMTA server rejected the request with status {status}: {body}"
		))
		.fix("Check the mail service logs and ensure KumoMTA is healthy")
}

/// KumoMTA may already hold the message. Wrap it in
/// [`SendError::OutcomeUnknown`] so the pipeline can tell it apart from a
/// definite rejection (`isTransmissionOutcomeUnknown`).
pub fn transmission_outcome_unknown(email_log_id: &str) -> ApiError {
	ApiError::new(502, "Email send status unknown")
		.why(format!(
			"The mail server did not confirm whether email {email_log_id} was accepted. It may already be on its way, so it was not marked as failed"
		))
		.fix("Do not resend it right away. Check the email's status in the logs; retrying with the same Idempotency-Key is always safe and returns this send")
}

pub fn attachment_too_large(
	filename: &str,
	actual_bytes: i64,
	limit_bytes: i64,
	plan_id: &str,
) -> ApiError {
	let actual_mb = js_to_fixed(megabytes(actual_bytes), 2);
	let limit_mb = js_to_fixed(megabytes(limit_bytes), 2);
	ApiError::new(413, "Attachment too large")
		.why(format!(
			"Attachment '{filename}' is {actual_mb} MB, but your '{plan_id}' plan allows {limit_mb} MB (per file and total per email)"
		))
		.fix("Remove or compress the attachment, or upgrade your plan for a larger attachment limit")
}

pub fn payload_too_large(actual_bytes: i64, limit_bytes: i64) -> ApiError {
	ApiError::new(413, "Email too large")
		.why(format!(
			"The composed email payload is {} MB, over the {} MB inject limit",
			js_to_fixed(megabytes(actual_bytes), 2),
			js_to_fixed(megabytes(limit_bytes), 0)
		))
		.fix("Reduce attachment size or HTML body, or upgrade your plan, then send again")
}

pub fn database_error(message: &str) -> ApiError {
	ApiError::new(500, "Database operation failed")
		.why(message)
		.fix("Please try again later or contact support if the issue persists")
}

pub fn attachment_load_failed(path: &str, reason: &str) -> ApiError {
	ApiError::new(400, "Attachment could not be loaded")
		.why(format!("Could not read attachment '{path}': {reason}"))
		.fix("Re-upload the file and send again. Attachments are loaded from the upload service, not from the mail server disk.")
}

pub fn invalid_tracking_signature() -> ApiError {
	ApiError::new(403, "Invalid tracking signature")
		.why("The tracking link has been tampered with or is invalid")
		.fix("Ensure the tracking link has not been modified or corrupted")
}

pub fn missing_email_body() -> ApiError {
	ApiError::new(400, "Missing email body")
		.why("Neither 'html' nor 'text' body was provided, and the referenced template has no rendered content")
		.fix("Provide at least one of 'html' or 'text' in the request body, or ensure the template has rendered HTML")
}

pub fn quota_exceeded(remaining: i64, required: i64, monthly_credits: i64) -> ApiError {
	ApiError::new(402, "Email quota exceeded")
		.why(format!(
			"This send needs {}, but only {remaining} remain of {monthly_credits} this period",
			plural(required, "credit")
		))
		.fix("Upgrade your plan, wait for the monthly reset, or reduce recipients for this send")
}

pub fn payment_overdue() -> ApiError {
	ApiError::new(402, "Payment overdue")
		.why(
			"Your subscription payment failed and the grace period has ended, so sending is paused",
		)
		.fix(
			"Update your payment method in Billing; sending resumes as soon as the payment succeeds",
		)
}

pub fn daily_quota_exceeded(used: i64, limit: i64, required: i64) -> ApiError {
	ApiError::new(402, "Daily email limit reached")
		.why(format!(
			"This send needs {}, but you have already sent {used} of {limit} today",
			plural(required, "email")
		))
		.fix("Wait until the daily limit resets, or upgrade your plan to remove the daily cap")
}

pub fn abuse_blocked(reasons: &[String]) -> ApiError {
	ApiError::new(403, "Message rejected")
		.why(format!(
			"This send matches outbound spam/abuse patterns ({}) and was not accepted",
			reasons.join(", ")
		))
		.fix("Remove phishing or spam content and carrier SMS/MMS gateway recipients, then contact support if this is legitimate mail")
}

/// `status` is `suspended` or `deleted`.
pub fn organization_suspended(status: &str) -> ApiError {
	ApiError::new(403, "Organization suspended")
		.why(format!(
			"This organization is {status} and cannot send email"
		))
		.fix("Contact support to review the suspension")
}

pub fn domain_age_daily_cap_exceeded(
	domain_name: &str,
	age_days: i64,
	cap: i64,
	sent_today: i64,
	required: i64,
) -> ApiError {
	ApiError::new(429, "New domain daily limit reached")
		.why(format!(
			"Domain {domain_name} is {age_days} day(s) old and limited to {cap} emails/day for the first 30 days. Already sent {sent_today} today, this send needs {required} more"
		))
		.fix("Send to highly engaged/verified contacts only for new domains, warm up gradually, or try again tomorrow. Limits automatically increase as the domain ages (20 → 50 → 100 → 250 → 500 → dynamic after 30 days) for all plans")
}

// ─── Resend ──────────────────────────────────────────────────────────────

/// `resend-email.controllers.ts`: `createError({ status: 404, message: "Email log not found", ... })`.
pub fn email_log_not_found(email_id: &str) -> ApiError {
	ApiError::new(404, "Email log not found")
		.why(format!(
			"No email with ID \"{email_id}\" was found in your organization."
		))
		.fix("Check the email ID and ensure it belongs to your active organization.")
}

// ─── Admin resend ────────────────────────────────────────────────────────

/// `admin-resend-email.route.ts` (inline `createError`s).
pub fn admin_resend_email_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Email not found")
		.why(format!("No email log with id {id}"))
		.fix("Check the email ID and try again")
}

pub fn only_failed_can_be_resent(status: &str) -> ApiError {
	ApiError::new(400, "Only failed emails can be resent").why(format!("This email is {status}"))
}

/// Attachment bytes aren't kept on the log, so a resend would silently go
/// out without them.
pub fn attachments_cannot_be_resent() -> ApiError {
	ApiError::new(400, "Emails with attachments can't be resent")
		.why("The resent copy would be missing its attachments")
		.fix("Ask the sender to send this email again")
}

// ─── RateLimitErrors ─────────────────────────────────────────────────────

pub fn rate_limit_exceeded(layer: &str, retry_after: i64) -> ApiError {
	ApiError::new(429, "Too Many Requests")
		.why(format!(
			"Rate limit exceeded on the {layer} layer. You have sent too many requests in the current time window."
		))
		.fix(format!(
			"Please wait {retry_after} seconds before retrying, or contact support to increase your limits."
		))
}

// ─── Pipeline signals ────────────────────────────────────────────────────

/// What a step of the send pipeline can fail with. Only [`SendError::Api`]
/// and [`SendError::OutcomeUnknown`] are client-facing ("structured", with a
/// status, in TS terms); the rest are internal signals or unexpected
/// failures.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
	/// A deliberate error (`createError`, `MailErrors.*`).
	#[error(transparent)]
	Api(#[from] ApiError),
	/// `MailErrors.transmissionOutcomeUnknown` (502), flagged
	/// `kumoOutcomeUnknown` so `isTransmissionOutcomeUnknown` is true.
	#[error("{0}")]
	OutcomeUnknown(ApiError),
	/// `KumoOutcomeUnknownError`: the inject request may have been accepted
	/// (timeout, dropped connection, unreadable 2xx body, partial
	/// acceptance). Step 6 turns it into [`SendError::OutcomeUnknown`].
	#[error("KumoMTA outcome unknown: {0}")]
	KumoOutcomeUnknown(String),
	/// `IdempotentReplayError`: a concurrent same-key send won the insert
	/// race; carries the winner's email log id.
	#[error("Idempotent replay")]
	IdempotentReplay(String),
	/// Anything else (database, network). Never shown to clients.
	#[error(transparent)]
	Internal(#[from] anyhow::Error),
}

impl From<sqlx::Error> for SendError {
	fn from(error: sqlx::Error) -> Self {
		Self::Internal(error.into())
	}
}

impl SendError {
	/// `isTransmissionOutcomeUnknown`.
	pub fn is_transmission_outcome_unknown(&self) -> bool {
		matches!(self, Self::OutcomeUnknown(_) | Self::KumoOutcomeUnknown(_))
	}

	/// The client-facing error, if this is one (TS: an error with a
	/// numeric `status`).
	pub fn structured(&self) -> Option<&ApiError> {
		match self {
			Self::Api(error) | Self::OutcomeUnknown(error) => Some(error),
			_ => None,
		}
	}

	/// What the route returns: structured errors as they are, anything else
	/// as a generic 500 (details logged by `ApiError::internal`).
	pub fn into_api_error(self) -> ApiError {
		match self {
			Self::Api(error) | Self::OutcomeUnknown(error) => error,
			other => ApiError::internal(format!("{other:#}")),
		}
	}
}

impl From<SendError> for ApiError {
	fn from(error: SendError) -> Self {
		error.into_api_error()
	}
}

pub type SendResult<T> = Result<T, SendError>;

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn to_fixed_rounds_halves_up_like_js() {
		assert_eq!(js_to_fixed(0.125, 2), "0.13");
		assert_eq!(js_to_fixed(1.0, 2), "1.00");
		assert_eq!(js_to_fixed(15.0, 0), "15");
		assert_eq!(js_to_fixed(1.234, 2), "1.23");
	}

	/// `test/credits-gate.test.ts`: `MailErrors.quotaExceeded`.
	#[test]
	fn quota_exceeded_wording() {
		let e = quota_exceeded(0, 1, 3000);
		assert_eq!(e.status.as_u16(), 402);
		assert_eq!(e.body.message, "Email quota exceeded");
		assert_eq!(
			e.body.why.as_deref(),
			Some("This send needs 1 credit, but only 0 remain of 3000 this period")
		);
		let e = quota_exceeded(2, 5, 3000);
		assert_eq!(
			e.body.why.as_deref(),
			Some("This send needs 5 credits, but only 2 remain of 3000 this period")
		);
	}

	/// `test/credits-gate.test.ts`: `MailErrors.dailyQuotaExceeded`.
	#[test]
	fn daily_quota_exceeded_wording() {
		let e = daily_quota_exceeded(200, 200, 1);
		assert_eq!(e.status.as_u16(), 402);
		assert_eq!(e.body.message, "Daily email limit reached");
		assert_eq!(
			e.body.why.as_deref(),
			Some("This send needs 1 email, but you have already sent 200 of 200 today")
		);
	}

	/// `test/credits-gate.test.ts`: `MailErrors.abuseBlocked`.
	#[test]
	fn abuse_blocked_lists_reasons() {
		let e = abuse_blocked(&["sms_gateway".into(), "phishing".into()]);
		assert_eq!(e.status.as_u16(), 403);
		assert!(
			e.body
				.why
				.as_deref()
				.unwrap()
				.contains("(sms_gateway, phishing)")
		);
	}

	#[test]
	fn send_error_classification() {
		let unknown = SendError::OutcomeUnknown(transmission_outcome_unknown("e1"));
		assert!(unknown.is_transmission_outcome_unknown());
		assert_eq!(unknown.into_api_error().status.as_u16(), 502);
		assert!(SendError::KumoOutcomeUnknown("x".into()).is_transmission_outcome_unknown());
		let internal = SendError::Internal(anyhow::anyhow!("db down"));
		assert!(internal.structured().is_none());
		assert_eq!(internal.into_api_error().status.as_u16(), 500);
	}

	#[test]
	fn admin_resend_wording() {
		let e = admin_resend_email_not_found("email_1");
		assert_eq!(
			(
				e.status.as_u16(),
				e.body.message.as_str(),
				e.body.why.as_deref()
			),
			(404, "Email not found", Some("No email log with id email_1"))
		);
		let e = only_failed_can_be_resent("sent");
		assert_eq!(e.status.as_u16(), 400);
		assert_eq!(e.body.why.as_deref(), Some("This email is sent"));
		assert!(e.body.fix.is_none());
		let e = attachments_cannot_be_resent();
		assert_eq!(e.body.message, "Emails with attachments can't be resent");
	}

	#[test]
	fn not_found_wording() {
		let error = email_log_not_found("email_x");
		assert_eq!(error.status.as_u16(), 404);
		assert_eq!(error.body.message, "Email log not found");
		assert_eq!(
			error.body.why.as_deref(),
			Some("No email with ID \"email_x\" was found in your organization.")
		);
	}
}
