//! `subscribers/signup-welcome.subscriber.ts`: on `events::USER_CREATED`
//! (queue group `admin-support-welcome-worker`), posts the welcome message
//! in the new user's support thread (`crate::signup_welcome::send`).

use reloop_service::bus::events;

use super::signin::UserCreated;
use crate::{signup_welcome, state::AppState};

pub fn spawn(state: &AppState) {
	let state = state.clone();
	state.bus.clone().subscribe(
		events::USER_CREATED,
		Some("admin-support-welcome-worker"),
		move |payload: UserCreated| {
			let state = state.clone();
			async move {
				if let Err(error) = signup_welcome::send(&state, &payload.id).await {
					tracing::error!(
						error = %format!("{error:#}"),
						user_id = %payload.id,
						"Failed to send signup welcome support message for USER_CREATED"
					);
				}
				Ok(())
			}
		},
	);
	tracing::info!("Signup welcome support subscriber registered");
}
