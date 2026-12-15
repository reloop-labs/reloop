//! `subscribers/domain-created.subscriber.ts`: on `events::DOMAIN_CREATED`
//! and `events::DOMAIN_UNDELETED` (queue group `admin-slack-worker`), a
//! "domain added" (or "restored") Slack alert, enriched with the
//! organization and user names.
//!
//! The organization in the alert is the domain row's, not the payload's
//! claim (RUST.md: identity comes from the database); the payload's is only
//! a fallback when the row cannot be read.

use reloop_service::bus::events;
use serde::Deserialize;
use sqlx::FromRow;

use crate::{slack::DomainAddedAlert, state::AppState};

/// `DomainCreatedPayload` (also the undelete payload).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainCreated {
	pub domain_id: String,
	pub domain: String,
	pub organization_id: String,
}

#[derive(Debug, Default, FromRow)]
struct DomainContext {
	organization_id: Option<String>,
	org_name: Option<String>,
	user_name: Option<String>,
	user_email: Option<String>,
}

async fn domain_context(state: &AppState, domain_id: &str) -> sqlx::Result<Option<DomainContext>> {
	sqlx::query_as(
		r#"SELECT d.organization_id, o.name AS org_name, u.name AS user_name,
			u.email AS user_email
		 FROM domain d
		 INNER JOIN organization o ON o.id = d.organization_id
		 INNER JOIN "user" u ON u.id = d.user_id
		 WHERE d.id = $1
		 LIMIT 1"#,
	)
	.bind(domain_id)
	.fetch_optional(&state.db)
	.await
}

fn alert(payload: &DomainCreated, context: DomainContext, restored: bool) -> DomainAddedAlert {
	DomainAddedAlert {
		domain: payload.domain.clone(),
		domain_id: payload.domain_id.clone(),
		org_id: Some(
			context
				.organization_id
				.unwrap_or_else(|| payload.organization_id.clone()),
		),
		org_name: context.org_name,
		user_name: context.user_name,
		user_email: context.user_email,
		restored,
	}
}

async fn notify(state: &AppState, payload: DomainCreated, restored: bool) {
	let context = match domain_context(state, &payload.domain_id).await {
		Ok(context) => context.unwrap_or_default(),
		Err(error) => {
			tracing::warn!(
				error = %error,
				domain_id = %payload.domain_id,
				"Could not enrich domain Slack alert from database"
			);
			DomainContext::default()
		}
	};
	state
		.slack
		.send_domain_added(&alert(&payload, context, restored))
		.await;
}

pub fn spawn(state: &AppState) {
	for (subject, restored) in [
		(events::DOMAIN_CREATED, false),
		(events::DOMAIN_UNDELETED, true),
	] {
		let state = state.clone();
		state.bus.clone().subscribe(
			subject,
			Some("admin-slack-worker"),
			move |payload: DomainCreated| {
				let state = state.clone();
				async move {
					notify(&state, payload, restored).await;
					Ok(())
				}
			},
		);
	}
	tracing::info!("Slack domain-created subscriber registered");
}

#[cfg(test)]
mod tests {
	use super::*;

	fn payload() -> DomainCreated {
		serde_json::from_str(
			r#"{"domainId":"dom_1","domain":"acme.com","organizationId":"org_claimed"}"#,
		)
		.unwrap()
	}

	#[test]
	fn the_domain_rows_organization_wins_over_the_payload() {
		let context = DomainContext {
			organization_id: Some("org_real".into()),
			org_name: Some("Acme".into()),
			..Default::default()
		};
		let alert = alert(&payload(), context, true);
		assert_eq!(alert.org_id.as_deref(), Some("org_real"));
		assert!(alert.restored);
		assert_eq!(alert.domain, "acme.com");
	}

	#[test]
	fn falls_back_to_the_payload_without_a_row() {
		let alert = alert(&payload(), DomainContext::default(), false);
		assert_eq!(alert.org_id.as_deref(), Some("org_claimed"));
		assert_eq!(alert.org_name, None);
	}
}
