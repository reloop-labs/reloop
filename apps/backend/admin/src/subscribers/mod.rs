//! NATS subscribers (`subscribers/*.subscriber.ts`), started from `main.rs`
//! through [`spawn_all`]. Use `state.bus.subscribe(subject, Some(queue), ..)`
//! with the TS queue group, so Bun and Rust replicas share the work during
//! the cutover: `admin-slack-worker` for the Slack alerts (and the abuse log and
//! escalation, which ride on the same `abuse.suspected` subscription) and
//! `admin-support-welcome-worker` for the signup welcome.

pub mod abuse_suspected;
pub mod domain_created;
pub mod signin;
pub mod signup_welcome;

use crate::state::AppState;

pub fn spawn_all(state: &AppState) {
	signin::spawn(state);
	domain_created::spawn(state);
	abuse_suspected::spawn(state);
	signup_welcome::spawn(state);
}
