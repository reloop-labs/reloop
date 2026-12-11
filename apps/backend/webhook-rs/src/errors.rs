//! This service's errors (`webhook.error-response.ts`). Messages, `why` and
//! `fix` are the TypeScript ones; clients match on the messages.

use reloop_service::ApiError;

const RETRY_LATER: &str = "Please try again later or contact support if the issue persists.";

pub fn not_found(webhook_id: &str) -> ApiError {
	ApiError::new(404, "Webhook not found")
		.why(format!(
			"No webhook with ID \"{webhook_id}\" exists for your organization."
		))
		.fix("Verify the webhook ID and ensure it belongs to your active organization.")
}

pub fn already_exists() -> ApiError {
	ApiError::new(409, "Webhook name already exists")
		.why("A webhook with this configuration or name already exists for your organization.")
		.fix("Use the existing webhook or delete it before creating a new one.")
}

/// 400 for a URL that parses but is not an allowed destination (SSRF
/// classifier, scheme, port). The TS service only checked `^https?://.+`.
pub fn invalid_url(url: &str, reason: &str) -> ApiError {
	ApiError::new(400, "Invalid webhook URL format")
		.why(format!(
			"The URL \"{}\" is not a valid webhook destination: {reason}",
			truncate(url, 200)
		))
		.fix("Ensure you are providing a valid HTTP/HTTPS URL (e.g., https://example.com/webhook).")
}

pub fn create_failed() -> ApiError {
	ApiError::new(500, "Failed to create webhook")
		.why("An unexpected error occurred while inserting the webhook into the database.")
		.fix(RETRY_LATER)
}

pub fn update_failed(webhook_id: &str) -> ApiError {
	ApiError::new(500, "Failed to update webhook")
		.why(format!(
			"An unexpected error occurred while updating the webhook \"{webhook_id}\"."
		))
		.fix(RETRY_LATER)
}

pub fn delete_failed(webhook_id: &str) -> ApiError {
	ApiError::new(500, "Failed to delete webhook")
		.why(format!(
			"An unexpected error occurred while deleting the webhook \"{webhook_id}\"."
		))
		.fix(RETRY_LATER)
}

/// 403 from the privileged-actor check (`privileged-actor.ts`).
pub fn forbidden(action: &str) -> ApiError {
	ApiError::new(403, "Not allowed")
		.why(format!(
			"Only organization owners and admins, or API keys without address restrictions, can {action}. It exposes the signing secret or produces events your endpoint would accept as genuine."
		))
		.fix("Ask an owner or admin, or use an unrestricted API key.")
}

pub fn listener_offline(session_id: &str) -> ApiError {
	ApiError::new(404, "Listener is not connected")
		.why(format!(
			"No active `reloop webhooks listen` session with ID \"{session_id}\" exists for your organization."
		))
		.fix("Start `reloop webhooks listen --forward-to <url>` and pick the listener again.")
}

pub fn delivery_not_found(delivery_id: &str) -> ApiError {
	ApiError::new(404, "Webhook delivery not found")
		.why(format!(
			"No webhook delivery with ID \"{delivery_id}\" exists for your organization."
		))
		.fix("Verify the delivery ID and ensure it belongs to your active organization.")
}

pub fn webhook_not_active(status: &str) -> ApiError {
	ApiError::new(400, "Webhook is not active")
		.why(format!(
			"Cannot replay delivery because the webhook is currently \"{status}\"."
		))
		.fix("Enable the webhook first before replaying delivery.")
}

/// The signing secret could not be encrypted or decrypted (missing or wrong
/// `WEBHOOK_ENCRYPTION_KEY`, tampered row). Details go to the log only.
pub fn secret_unavailable(error: impl std::fmt::Display) -> ApiError {
	tracing::error!(error = %error, "Webhook secret crypto failed");
	ApiError::new(500, "Webhook secret unavailable")
		.why("The webhook signing secret could not be read or stored securely.")
		.fix(RETRY_LATER)
}

/// 422 for offset pagination past [`crate::config::MAX_OFFSET_WINDOW`].
pub fn offset_too_deep(max: u64) -> ApiError {
	ApiError::validation(
		"query",
		vec![reloop_service::error::ApiFieldError {
			path: "/page".into(),
			message: format!("page × limit must be at most {max}; use `cursor` to page further"),
		}],
	)
}

/// At most `max` characters, for echoing caller input into messages.
pub fn truncate(text: &str, max: usize) -> String {
	match text.char_indices().nth(max) {
		Some((index, _)) => format!("{}…", &text[..index]),
		None => text.to_string(),
	}
}
