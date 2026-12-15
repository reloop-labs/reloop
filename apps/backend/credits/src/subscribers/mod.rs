//! NATS subscribers, port of `subscribers/*` (`loader.ts`). Subjects and
//! queue groups are the TS ones, so during a cutover each event is handled
//! by exactly one of the two services. Handlers are in `email.rs`,
//! `inbound.rs` and `organization.rs`.
//!
//! `reloop_service::bus::Bus::subscribe` decodes the JSON payload, runs each
//! message in its own task and logs a handler `Err`; it never panics and
//! retries the subscription in the background when NATS is down.

pub mod email;
pub mod inbound;
pub mod organization;

use reloop_service::bus::events;

use crate::{
	models::{EmailSentPayload, InboundEmailReceivedPayload, OrganizationCreatedPayload},
	state::AppState,
};

pub const EMAIL_SENT_QUEUE: &str = "credits-email-sent-worker";
pub const INBOUND_RECEIVED_QUEUE: &str = "credits-inbound-received-worker";
pub const ORG_CREATED_QUEUE: &str = "credits-org-created-worker";

/// `initSubscribers`.
pub fn spawn(state: &AppState) {
	let s = state.clone();
	state.bus.subscribe(
		events::ORGANIZATION_CREATED,
		Some(ORG_CREATED_QUEUE),
		move |payload: OrganizationCreatedPayload| {
			let state = s.clone();
			async move { organization::handle_organization_created(&state, payload).await }
		},
	);
	let s = state.clone();
	state.bus.subscribe(
		events::EMAIL_SENT,
		Some(EMAIL_SENT_QUEUE),
		move |payload: EmailSentPayload| {
			let state = s.clone();
			async move { email::handle_email_sent(&state, payload).await }
		},
	);
	let s = state.clone();
	state.bus.subscribe(
		events::INBOUND_EMAIL_RECEIVED,
		Some(INBOUND_RECEIVED_QUEUE),
		move |payload: InboundEmailReceivedPayload| {
			let state = s.clone();
			async move { inbound::handle_inbound_received(&state, payload).await }
		},
	);
	tracing::info!("Credits subscribers initialized");
}
