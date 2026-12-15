//! `subscribers/signin.subscriber.ts`: on `events::USER_CREATED` (queue group
//! `admin-slack-worker`), a "new user signed in" Slack alert, de-duplicated
//! per email for 60 seconds (key `admin:slack:signin:<email>`).

use reloop_service::bus::events;
use serde::Deserialize;

use crate::{cache::first_within, slack::SigninAlert, state::AppState};

const DEDUP_TTL_SECONDS: u64 = 60;

/// `UserCreatedPayload`.
#[derive(Debug, Deserialize)]
pub struct UserCreated {
	pub id: String,
	pub email: String,
	#[serde(default)]
	pub name: Option<String>,
}

/// The alert for a new user (`fullName` falls back to "User").
pub fn alert_for(payload: &UserCreated) -> SigninAlert {
	SigninAlert {
		email: payload.email.clone(),
		full_name: payload
			.name
			.clone()
			.filter(|name| !name.is_empty())
			.unwrap_or_else(|| "User".into()),
		user_id: Some(payload.id.clone()),
		is_new_user: true,
		..Default::default()
	}
}

pub fn spawn(state: &AppState) {
	let state = state.clone();
	state.bus.clone().subscribe(
		events::USER_CREATED,
		Some("admin-slack-worker"),
		move |payload: UserCreated| {
			let state = state.clone();
			async move {
				let key = format!("slack:signin:{}", payload.email);
				if !first_within(&state.cache, &key, DEDUP_TTL_SECONDS).await {
					tracing::debug!(email = %payload.email, "Duplicate USER_CREATED Slack alert, skipping");
					return Ok(());
				}
				state.slack.send_signin(&alert_for(&payload)).await;
				Ok(())
			}
		},
	);
	tracing::info!("Slack sign-in subscriber registered");
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_the_payload_and_builds_a_new_user_alert() {
		let payload: UserCreated =
			serde_json::from_str(r#"{"id":"user_1","email":"a@b.co"}"#).unwrap();
		let alert = alert_for(&payload);
		assert_eq!(alert.full_name, "User");
		assert_eq!(alert.user_id.as_deref(), Some("user_1"));
		assert!(alert.is_new_user);
		let named: UserCreated =
			serde_json::from_str(r#"{"id":"user_1","email":"a@b.co","name":"Ann"}"#).unwrap();
		assert_eq!(alert_for(&named).full_name, "Ann");
	}
}
