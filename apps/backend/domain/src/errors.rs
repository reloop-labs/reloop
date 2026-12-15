//! This service's errors, a port of `src/error/domain.error-response.ts`:
//! same statuses, messages, `why` and `fix` (`AuthErrors`, `DomainErrors`,
//! `SmtpProviderErrors`, `KumoMtaErrors`). Every group uses these; add a new
//! one here only when the TS threw it inline (`createError` in a
//! controller), next to the controller's group as a `pub fn` in its own
//! module instead.
//!
//! Unexpected failures (SQL, NATS) go through `ApiError::internal`, which
//! logs the cause and answers a generic 500. Where the TS put a raw error
//! message in `why` (`databaseError(message)` with our own text is fine), do
//! not pass driver errors into these.

use reloop_service::ApiError;

/// `AuthErrors`.
pub mod auth {
	use super::*;

	/// `AuthErrors.unauthorized(why, fix?)`.
	pub fn unauthorized(why: &str, fix: Option<&str>) -> ApiError {
		ApiError::new(401, "Unauthorized")
			.why(why)
			.fix(fix.unwrap_or("Please provide valid credentials"))
	}

	/// What `assertInternalSecret` throws.
	pub fn internal_secret_required() -> ApiError {
		unauthorized(
			"Internal secret required",
			Some("This endpoint is only for Reloop's own mail servers."),
		)
	}
}

/// `DomainErrors`.
pub mod domain {
	use super::*;

	pub fn domain_already_exists(domain: &str) -> ApiError {
		ApiError::new(409, "Domain already exists")
			.why(format!(
				"The domain {domain} is already registered in our system for your organization."
			))
			.fix("Try using a different domain or manage the existing one from your dashboard.")
	}

	pub fn domain_not_found(domain_id: &str) -> ApiError {
		ApiError::new(404, "Domain not found")
			.why(format!(
				"The domain with ID {domain_id} was not found or you don't have permission to access it."
			))
			.fix("Verify the domain ID and ensure it belongs to your active organization.")
	}

	/// `invalidDomain(domain, reason?)`: the reason is both message and why.
	pub fn invalid_domain(domain: &str, reason: Option<&str>) -> ApiError {
		let (message, why) = match reason {
			Some(reason) => (reason.to_string(), reason.to_string()),
			None => (
				"Invalid domain".to_string(),
				format!("The domain {domain} is invalid or cannot be processed."),
			),
		};
		ApiError::new(400, message)
			.why(why)
			.fix("Ensure you are providing a valid FQDN (e.g., example.com).")
	}

	pub fn failed_to_undelete(domain: &str) -> ApiError {
		ApiError::new(500, "Failed to undelete domain")
			.why(format!(
				"An error occurred while trying to restore the domain {domain}."
			))
			.fix("Please try again later or contact support if the issue persists.")
	}

	pub fn verification_failed(domain_name: &str, details: &str) -> ApiError {
		ApiError::new(500, "Verification process failed")
			.why(format!(
				"Could not start or complete verification for {domain_name}: {details}"
			))
			.fix("Check your DNS settings and try again.")
	}

	/// `databaseError(message)`: pass our own text, never a driver error.
	pub fn database_error(message: &str) -> ApiError {
		ApiError::new(500, "Database operation failed")
			.why(message)
			.fix("Please try again later or contact support.")
	}

	pub fn domain_limit_reached(used: i64, limit: i64) -> ApiError {
		ApiError::new(402, "Domain limit reached")
			.why(format!(
				"Your plan allows {limit} custom domain{} and you already have {used}.",
				if limit == 1 { "" } else { "s" }
			))
			.fix("Delete an existing domain or upgrade your plan to add more.")
	}
}

/// `SmtpProviderErrors`.
pub mod smtp_provider {
	use super::*;

	pub fn not_found(id: &str) -> ApiError {
		ApiError::new(404, "SMTP provider not found")
			.why(format!(
				"The SMTP provider {id} was not found or you don't have permission to access it."
			))
			.fix("Verify the provider ID and ensure it belongs to your active organization.")
	}

	pub fn limit_reached(used: i64, limit: i64) -> ApiError {
		let why = if limit == 0 {
			"Your plan does not include bring-your-own SMTP.".to_string()
		} else {
			format!(
				"Your plan allows {limit} SMTP provider{} and you already have {used}.",
				if limit == 1 { "" } else { "s" }
			)
		};
		ApiError::new(402, "SMTP provider limit reached")
			.why(why)
			.fix("Delete an existing provider or upgrade your plan.")
	}

	pub fn host_blocked(host: &str) -> ApiError {
		ApiError::new(400, "SMTP host not allowed")
			.why(format!(
				"{host} resolves to a private, local, or reserved address."
			))
			.fix("Use the public hostname of your SMTP server.")
	}

	pub fn host_unresolvable(host: &str) -> ApiError {
		ApiError::new(400, "SMTP host could not be resolved")
			.why(format!("DNS lookup for {host} failed."))
			.fix("Check the hostname spelling.")
	}

	pub fn plaintext_not_allowed() -> ApiError {
		ApiError::new(400, "Plaintext SMTP is not allowed")
			.why("Relaying without STARTTLS would send your SMTP password in clear text.")
			.fix("Use security \"starttls\" on port 587 (or 25/2525).")
	}

	/// Not in the TS (security deviation; see README).
	pub fn password_required_for_new_host() -> ApiError {
		ApiError::new(422, "Password required to change the SMTP host")
			.why("The stored SMTP password is only sent to the host it was saved for.")
			.fix("Send password together with the new host.")
	}

	pub fn encryption_unavailable() -> ApiError {
		ApiError::new(500, "Secret storage is not configured")
			.why("WEBHOOK_ENCRYPTION_KEY is not set, so SMTP passwords cannot be stored safely.")
			.fix("Set WEBHOOK_ENCRYPTION_KEY (32 bytes or 64 hex chars) on the domain service.")
	}
}

/// `KumoMtaErrors`.
pub mod kumomta {
	use super::*;

	pub fn domain_not_found(domain_name: &str) -> ApiError {
		ApiError::new(404, "Domain not found")
			.why(format!(
				"The domain {domain_name} is not registered in our system."
			))
			.fix("Please check the domain spelling and register it if needed.")
	}

	pub fn domain_not_active(domain_name: &str) -> ApiError {
		ApiError::new(404, "Domain not active")
			.why(format!(
				"The domain {domain_name} is found but is not active or verified."
			))
			.fix("Verify the domain's DNS records and ensure its status is active.")
	}

	/// 422 so the SMTP policy relays the message to the client as 5.7.1; a
	/// 403 there is masked as a generic rejection.
	pub fn domain_blocked(domain_name: &str, message: Option<&str>) -> ApiError {
		let detail = blocked_detail(domain_name, message);
		ApiError::new(422, detail.clone())
			.why(detail)
			.fix("Contact support to review the block on this domain.")
	}

	pub fn domain_dns_not_verified(domain_name: &str, reason: &str) -> ApiError {
		let detail = format!(
			"Email was not sent. {domain_name} failed DNS verification. {reason}. The domain status is now failed."
		);
		ApiError::new(422, detail.clone()).why(detail).fix(
			"Update the DNS records at your provider, verify the domain in the dashboard, then send again.",
		)
	}

	pub fn dkim_key_not_found(domain_name: &str) -> ApiError {
		ApiError::new(404, "DKIM key not found")
			.why(format!(
				"Could not retrieve the DKIM signing key for domain {domain_name}."
			))
			.fix("Generate a new DKIM record for this domain.")
	}

	pub fn failed_to_insert_log() -> ApiError {
		ApiError::new(400, "Failed to insert email log")
			.why("The system was unable to save the email log database entry.")
			.fix("Please try again later or verify database status.")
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

	pub fn quota_exceeded(remaining: i64, required: i64, monthly_credits: i64) -> ApiError {
		ApiError::new(402, "Email quota exceeded")
			.why(format!(
				"This send needs {required} credit{}, but only {remaining} remain of {monthly_credits} this period",
				if required == 1 { "" } else { "s" }
			))
			.fix("Upgrade your plan, wait for the monthly reset, or reduce recipients for this send")
	}

	pub fn daily_quota_exceeded(used: i64, limit: i64, required: i64) -> ApiError {
		ApiError::new(402, "Daily email limit reached")
			.why(format!(
				"This send needs {required} email{}, but you have already sent {used} of {limit} today",
				if required == 1 { "" } else { "s" }
			))
			.fix("Wait until the daily limit resets, or upgrade your plan to remove the daily cap")
	}

	pub fn api_key_address_not_allowed(address: &str) -> ApiError {
		ApiError::new(
			403,
			format!("API key is not allowed to send from {address}"),
		)
		.why(format!(
			"This API key is restricted to specific domains or addresses, and {address} is not one of them"
		))
		.fix(
			"Send from an address the key allows, or use a key with access to this domain or address",
		)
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

	pub fn sending_paused(domain_name: &str, reason: &str, retry_after_seconds: i64) -> ApiError {
		ApiError::new(403, "Sending temporarily paused")
			.why(format!(
				"Sending is paused for {domain_name} ({reason}): its bounce/complaint rate is above the delivery threshold"
			))
			.fix(format!(
				"Wait {retry_after_seconds}s for the cooldown to expire, clean your recipient list, then retry. Your other domains can still send. Contact support if you need an early review"
			))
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

	/// `(bytes / 1048576).toFixed(2)`.
	fn megabytes(bytes: i64) -> String {
		format!("{:.2}", bytes as f64 / (1024.0 * 1024.0))
	}

	pub fn message_too_large(actual_bytes: i64, limit_bytes: i64, plan_id: &str) -> ApiError {
		ApiError::new(413, "Message too large")
			.why(format!(
				"This message is {} MB, but your '{plan_id}' plan allows {} MB per send",
				megabytes(actual_bytes),
				megabytes(limit_bytes)
			))
			.fix("Reduce attachment size or upgrade your plan for a larger limit")
	}

	pub fn undeliverable_recipient_domain(recipient: &str, domain_name: &str) -> ApiError {
		let detail = format!(
			"Email was not sent. Recipient \"{recipient}\" uses \"{domain_name}\", which never accepts mail (reserved for documentation/testing) and delivery would always fail."
		);
		ApiError::new(
			400,
			format!("Recipient domain \"{domain_name}\" is not deliverable"),
		)
		.why(detail)
		.fix("Send to a real mailbox domain instead. Replace example.com / example.org / example.net and .test / .invalid / .example / .localhost recipients")
	}

	/// `blockedDetail` (`@reloop/db/ensure-sending-domain-verified`):
	/// customer-facing rejection text for an admin-blocked domain.
	pub fn blocked_detail(domain_name: &str, message: Option<&str>) -> String {
		let base = format!("Email was not sent. Sending from {domain_name} has been blocked.");
		match message.map(str::trim).filter(|m| !m.is_empty()) {
			Some(message) => format!("{base} {message}"),
			None => base,
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn invalid_domain_uses_the_reason_as_message() {
		let e = domain::invalid_domain("www.x.com", Some("No www"));
		assert_eq!(e.status, 400);
		assert_eq!(e.body.message, "No www");
		assert_eq!(e.body.why.as_deref(), Some("No www"));
		let e = domain::invalid_domain("x", None);
		assert_eq!(e.body.message, "Invalid domain");
		assert_eq!(
			e.body.why.as_deref(),
			Some("The domain x is invalid or cannot be processed.")
		);
	}

	#[test]
	fn plurals_and_sizes() {
		assert!(
			domain::domain_limit_reached(1, 1)
				.body
				.why
				.unwrap()
				.contains("1 custom domain and")
		);
		assert_eq!(
			smtp_provider::limit_reached(0, 0).body.why.as_deref(),
			Some("Your plan does not include bring-your-own SMTP.")
		);
		let e = kumomta::message_too_large(1_572_864, 1_048_576, "free");
		assert_eq!(
			e.body.why.as_deref(),
			Some("This message is 1.50 MB, but your 'free' plan allows 1.00 MB per send")
		);
		assert_eq!(
			kumomta::quota_exceeded(0, 1, 100).body.why.as_deref(),
			Some("This send needs 1 credit, but only 0 remain of 100 this period")
		);
	}

	#[test]
	fn blocked_detail_appends_a_trimmed_message() {
		assert_eq!(
			kumomta::blocked_detail("a.com", Some("  Spam. ")),
			"Email was not sent. Sending from a.com has been blocked. Spam."
		);
		assert_eq!(
			kumomta::blocked_detail("a.com", Some("  ")),
			"Email was not sent. Sending from a.com has been blocked."
		);
		let e = kumomta::domain_blocked("a.com", None);
		assert_eq!(e.status, 422);
		assert_eq!(e.body.message, e.body.why.clone().unwrap());
	}
}
