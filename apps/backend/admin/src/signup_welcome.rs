//! The welcome message posted in a new user's support thread
//! (`services/support/signup-welcome.ts` and `send-signup-welcome.ts`;
//! tests from `test/signup-welcome.test.ts`). Called by
//! `subscribers::signup_welcome`.
//!
//! Sent as `SUPPORT_WELCOME_SENDER_EMAIL`'s user, else the first platform
//! admin. Skips the sender's own account and threads that already hold the
//! message.

use reloop_service::auth::PLATFORM_ADMIN_ROLE;

use crate::{
	models::SenderRole,
	routes::support::{
		hub::ConversationUpdate,
		service::{self, NewMessage},
	},
	state::AppState,
};

/// `SIGNUP_WELCOME_SUPPORT_MESSAGE`.
pub const MESSAGE: &str = "Hey, Pranav here. If you get stuck on domains, DNS, or sending, ping me in this thread. I read these.";

/// `conversationAlreadyWelcomed`.
pub fn already_welcomed<'a>(bodies: impl IntoIterator<Item = &'a str>) -> bool {
	bodies.into_iter().any(|body| body.trim() == MESSAGE)
}

/// `pickWelcomeSender`: the configured sender when an email is configured
/// (never another admin in its place), else the first platform admin.
pub fn pick_sender(
	configured_email: &str,
	user_for_configured_email: Option<String>,
	first_super_admin: Option<String>,
) -> Option<String> {
	if configured_email.is_empty() {
		first_super_admin
	} else {
		user_for_configured_email
	}
}

async fn resolve_sender(state: &AppState) -> sqlx::Result<Option<String>> {
	let email = state.config.support_welcome_sender_email.as_str();
	if !email.is_empty() {
		let found = sqlx::query_scalar(r#"SELECT id FROM "user" WHERE email = $1 LIMIT 1"#)
			.bind(email.to_lowercase())
			.fetch_optional(&state.db)
			.await?;
		return Ok(pick_sender(email, found, None));
	}
	let first = sqlx::query_scalar(
		r#"SELECT id FROM "user" WHERE role::text = $1 ORDER BY created_at ASC LIMIT 1"#,
	)
	.bind(PLATFORM_ADMIN_ROLE)
	.fetch_optional(&state.db)
	.await?;
	Ok(pick_sender(email, None, first))
}

/// `sendSignupWelcomeSupportMessage`: whether a welcome was posted.
pub async fn send(state: &AppState, user_id: &str) -> anyhow::Result<bool> {
	let Some(sender_user_id) = resolve_sender(state).await? else {
		tracing::warn!(
			user_id,
			configured = !state.config.support_welcome_sender_email.is_empty(),
			"Skipping signup welcome support message; no sender user configured"
		);
		return Ok(false);
	};
	if sender_user_id == user_id {
		tracing::info!(
			user_id,
			"Skipping signup welcome support message for the sender account"
		);
		return Ok(false);
	}

	let target: Option<(Option<String>,)> =
		sqlx::query_as(r#"SELECT active_organization_id FROM "user" WHERE id = $1"#)
			.bind(user_id)
			.fetch_optional(&state.db)
			.await?;
	let Some((active_organization_id,)) = target else {
		tracing::warn!(
			user_id,
			"Skipping signup welcome support message; user not found"
		);
		return Ok(false);
	};

	let mut conn = state.db.acquire().await?;
	let thread = service::get_or_create_my_conversation(
		&mut conn,
		user_id,
		active_organization_id.as_deref(),
	)
	.await
	.map_err(|e| anyhow::anyhow!("{}", e.body.message))?;
	let conversation_id = thread.conversation.id.clone();

	if already_welcomed(thread.messages.iter().map(|m| m.body.as_str())) {
		tracing::info!(
			user_id,
			conversation_id,
			"Signup welcome support message already present, skipping"
		);
		return Ok(false);
	}
	let created = service::create_message(
		state,
		&mut conn,
		NewMessage {
			conversation_id: &conversation_id,
			sender_user_id: &sender_user_id,
			sender_role: SenderRole::Admin,
			body: MESSAGE,
			is_platform_admin: true,
		},
	)
	.await
	.map_err(|e| anyhow::anyhow!("{}", e.body.message))?;
	state
		.support
		.broadcast_conversation_update(ConversationUpdate {
			conversation_id: &conversation_id,
			conversation_for_admin: &created.conversation_for_admin,
			conversation_for_user: &created.conversation_for_user,
			message: Some(&created.message),
		});
	tracing::info!(
		user_id,
		conversation_id,
		"Sent signup welcome support message"
	);
	Ok(true)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn uses_the_agreed_founder_copy() {
		assert_eq!(
			MESSAGE,
			"Hey, Pranav here. If you get stuck on domains, DNS, or sending, ping me in this thread. I read these."
		);
	}

	#[test]
	fn sends_when_the_thread_has_no_welcome_yet() {
		assert!(!already_welcomed([]));
		assert!(!already_welcomed(["I'm having trouble sending emails."]));
	}

	#[test]
	fn skips_when_the_welcome_is_already_in_the_thread() {
		assert!(already_welcomed([MESSAGE]));
		let padded = format!("  {MESSAGE}  ");
		assert!(already_welcomed([padded.as_str()]));
	}

	#[test]
	fn sends_as_the_configured_email_when_that_user_exists() {
		assert_eq!(
			pick_sender(
				"pranav@reloop.sh",
				Some("user_pranav".into()),
				Some("user_other_admin".into())
			)
			.as_deref(),
			Some("user_pranav")
		);
	}

	#[test]
	fn does_not_fall_back_to_another_admin_when_the_configured_email_is_missing() {
		assert_eq!(
			pick_sender("pranav@reloop.sh", None, Some("user_other_admin".into())),
			None
		);
	}

	#[test]
	fn falls_back_to_the_first_super_admin_when_no_sender_email_is_configured() {
		assert_eq!(
			pick_sender("", None, Some("user_admin".into())).as_deref(),
			Some("user_admin")
		);
	}

	#[test]
	fn skips_when_no_sender_can_be_resolved() {
		assert_eq!(pick_sender("", None, None), None);
	}
}
