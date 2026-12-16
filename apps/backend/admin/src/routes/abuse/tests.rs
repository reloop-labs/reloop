//! Abuse logging, escalation and review against a real Postgres.
//!
//! Opt-in because they write rows (namespaced and removed afterwards, even
//! on panic): `ADMIN_DB_TESTS=1 cargo test -p be-admin`. Needs migration
//! `0055_abuse_event_and_restriction`.

use axum::extract::{Path, State};
use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use super::{
	db::{self, NewAbuseEvent},
	models::{DismissBody, LiftBody, QueueQuery, QueueStatus, RestrictBody},
	rules::{self, Source, Trigger},
	service::{self, DismissOutcome, now_utc},
	*,
};
use crate::{
	extract::{JsonBody, QueryParams},
	test_db::{Fixture, admin, with_db},
};

fn event(org: &str, action: &'static str, strong: bool, source: Source) -> NewAbuseEvent {
	NewAbuseEvent {
		organization_id: org.to_string(),
		email_log_id: None,
		source,
		severity: if action == "blocked" {
			"high"
		} else {
			"medium"
		},
		action,
		strong_evidence: strong,
		reasons: vec!["credential_harvest".into()],
		evidence: if strong {
			vec![
				"credential_form".into(),
				"lookalike_from".into(),
				rules::PHISH_HIGH_EVIDENCE.into(),
			]
		} else if action == "blocked" {
			// The send check's phishing analysis blocked it.
			vec![rules::PHISH_HIGH_EVIDENCE.into()]
		} else {
			Vec::new()
		},
		from_email: Some("security@paypa1-alerts.test".into()),
		subject: Some("Verify your account".into()),
		recipient_count: Some(5),
		urls: vec!["https://paypa1-login.test/verify".into()],
		body_excerpt: Some("Your account is locked. Verify now.".into()),
	}
}

async fn record(pool: &PgPool, event: &NewAbuseEvent, at: DateTime<Utc>) -> String {
	db::insert_event(pool, event, at)
		.await
		.expect("insert event")
		.expect("organization exists")
}

#[derive(Debug, sqlx::FromRow)]
struct OrgState {
	status: String,
	restricted_at: Option<DateTime<Utc>>,
	restricted_by: Option<String>,
	restriction_message: Option<String>,
	is_suspect: bool,
	suspect_category: Option<String>,
}

async fn org_state(pool: &PgPool, org: &str) -> OrgState {
	sqlx::query_as(
		r#"SELECT status::text AS status, restricted_at, restricted_by, restriction_message,
			is_suspect, suspect_category
		FROM organization WHERE id = $1"#,
	)
	.bind(org)
	.fetch_one(pool)
	.await
	.unwrap()
}

async fn event_statuses(pool: &PgPool, org: &str) -> Vec<String> {
	sqlx::query_scalar(
		"SELECT status FROM abuse_event WHERE organization_id = $1 ORDER BY created_at, id",
	)
	.bind(org)
	.fetch_all(pool)
	.await
	.unwrap()
}

/// A tracked organization (its actor-less audit rows are cleaned up too).
async fn new_org(fx: &Fixture, label: &str) -> String {
	let org = fx.new_org(label).await;
	fx.track("organization", &org);
	org
}

#[tokio::test]
async fn events_for_unknown_organizations_are_not_stored() {
	with_db(|fx| async move {
		let ghost = format!("{}_no_org", fx.tag);
		let stored = db::insert_event(
			&fx.state.db,
			&event(&ghost, "blocked", false, Source::Api),
			now_utc(),
		)
		.await
		.unwrap();
		assert_eq!(stored, None);
	})
	.await;
}

#[tokio::test]
async fn strong_evidence_restricts_once() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let org = new_org(&fx, "abuse_strong").await;
		let now = now_utc();
		let strong = event(&org, "blocked", true, Source::Smtp);
		record(&pool, &strong, now).await;

		let restriction = service::auto_escalate(&pool, &strong, 3, now)
			.await
			.unwrap()
			.expect("restricted");
		assert_eq!(restriction.trigger, Trigger::StrongEvidence);
		assert!(restriction.reason.contains("credential_form"));

		let state = org_state(&pool, &org).await;
		assert_eq!(state.status, "suspended");
		assert_eq!(state.restricted_by.as_deref(), Some(rules::AUTO_ACTOR));
		assert_eq!(
			state.restriction_message.as_deref(),
			Some(rules::DEFAULT_CUSTOMER_MESSAGE)
		);
		assert!(state.restricted_at.is_some());
		assert!(state.is_suspect);
		assert_eq!(state.suspect_category.as_deref(), Some("phishing"));
		assert_eq!(event_statuses(&pool, &org).await, vec!["actioned"]);

		let actor: Option<String> = sqlx::query_scalar(
			"SELECT actor_user_id FROM admin_audit_log WHERE resource_id = $1 AND action = $2",
		)
		.bind(&org)
		.bind(service::RESTRICTED_ACTION)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(actor, None);

		// Another strong event on the now restricted organization: no-op.
		record(&pool, &strong, now).await;
		assert_eq!(
			service::auto_escalate(&pool, &strong, 3, now)
				.await
				.unwrap(),
			None
		);
		assert_eq!(
			fx.audit_actions(&org).await,
			vec![service::RESTRICTED_ACTION]
		);
	})
	.await;
}

#[tokio::test]
async fn blocked_sends_restrict_at_the_threshold() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let org = new_org(&fx, "abuse_threshold").await;
		let now = now_utc();
		let blocked = event(&org, "blocked", false, Source::Api);

		// Older than an hour, allowed sends and reputation pauses don't count.
		record(&pool, &blocked, now - Duration::hours(2)).await;
		record(&pool, &event(&org, "allowed", false, Source::Api), now).await;
		record(
			&pool,
			&event(&org, "blocked", false, Source::Reputation),
			now,
		)
		.await;
		record(&pool, &blocked, now).await;
		assert_eq!(
			service::auto_escalate(&pool, &blocked, 3, now)
				.await
				.unwrap(),
			None
		);
		record(&pool, &blocked, now).await;
		assert_eq!(
			service::auto_escalate(&pool, &blocked, 3, now)
				.await
				.unwrap(),
			None
		);
		assert_eq!(org_state(&pool, &org).await.status, "active");

		record(&pool, &blocked, now).await;
		let restriction = service::auto_escalate(&pool, &blocked, 3, now)
			.await
			.unwrap()
			.expect("restricted");
		assert_eq!(restriction.trigger, Trigger::BlockedSends(3));
		assert_eq!(org_state(&pool, &org).await.status, "suspended");
	})
	.await;
}

#[tokio::test]
async fn non_phishing_blocks_never_restrict() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let org = new_org(&fx, "abuse_sms_gateway").await;
		let now = now_utc();
		// A customer's welcome mail to 1234567890@gmail.com-style signups:
		// blocked as an SMS gateway, never a phishing block.
		let mut gateway = event(&org, "blocked", false, Source::Api);
		gateway.reasons = vec!["sms_gateway".into()];
		gateway.evidence = Vec::new();
		for _ in 0..5 {
			record(&pool, &gateway, now).await;
			assert_eq!(
				service::auto_escalate(&pool, &gateway, 3, now)
					.await
					.unwrap(),
				None
			);
		}
		// Phishing blocks don't count the gateway blocks either.
		let phishing = event(&org, "blocked", false, Source::Api);
		for _ in 0..2 {
			record(&pool, &phishing, now).await;
			assert_eq!(
				service::auto_escalate(&pool, &phishing, 3, now)
					.await
					.unwrap(),
				None
			);
		}
		assert_eq!(org_state(&pool, &org).await.status, "active");
	})
	.await;
}

#[tokio::test]
async fn reactivating_through_status_or_unblock_closes_the_restriction() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let actor = fx.new_user("abuse_reactivator", "super-admin").await;
		let org = new_org(&fx, "abuse_reactivate").await;
		let now = now_utc();
		let strong = event(&org, "blocked", true, Source::Api);
		record(&pool, &strong, now).await;
		service::auto_escalate(&pool, &strong, 3, now)
			.await
			.unwrap()
			.expect("restricted");
		// An event after the restriction stays open.
		record(
			&pool,
			&event(&org, "blocked", false, Source::Api),
			now + Duration::seconds(1),
		)
		.await;

		let unrestricted = crate::routes::organizations::status::set_organization_status(
			&pool,
			&actor,
			&org,
			crate::routes::organizations::models::OrganizationStatus::Active,
			Some("Reviewed".into()),
		)
		.await
		.unwrap();
		assert!(unrestricted);
		let state = org_state(&pool, &org).await;
		assert_eq!(state.status, "active");
		assert_eq!(state.restricted_at, None);
		assert!(!state.is_suspect);
		assert_eq!(state.suspect_category, None);
		assert_eq!(
			event_statuses(&pool, &org).await,
			vec!["actioned", "dismissed"]
		);
		// Nothing left to end.
		assert!(
			!crate::routes::organizations::status::set_organization_status(
				&pool,
				&actor,
				&org,
				crate::routes::organizations::models::OrganizationStatus::Active,
				None,
			)
			.await
			.unwrap()
		);
	})
	.await;
}

#[tokio::test]
async fn retention_clears_old_content_only() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let org = new_org(&fx, "abuse_retention").await;
		let now = now_utc();
		let old_allowed = record(
			&pool,
			&event(&org, "allowed", false, Source::Api),
			now - Duration::days(31),
		)
		.await;
		let old_open_blocked = record(
			&pool,
			&event(&org, "blocked", false, Source::Api),
			now - Duration::days(31),
		)
		.await;
		let ancient = record(
			&pool,
			&event(&org, "blocked", false, Source::Api),
			now - Duration::days(91),
		)
		.await;
		let fresh = record(&pool, &event(&org, "allowed", false, Source::Api), now).await;
		super::retention::sweep(&pool).await.unwrap();
		let content = |id: String| {
			let pool = pool.clone();
			async move {
				sqlx::query_scalar::<_, bool>(
					"SELECT body_excerpt IS NOT NULL AND urls <> '[]'::jsonb FROM abuse_event WHERE id = $1",
				)
				.bind(id)
				.fetch_one(&pool)
				.await
				.unwrap()
			}
		};
		assert!(!content(old_allowed).await);
		assert!(content(old_open_blocked).await);
		assert!(!content(ancient).await);
		assert!(content(fresh).await);
	})
	.await;
}

#[tokio::test]
async fn reputation_events_and_suspended_orgs_are_not_auto_restricted() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let reputation_org = new_org(&fx, "abuse_reputation").await;
		let now = now_utc();
		let reputation = event(&reputation_org, "blocked", true, Source::Reputation);
		for _ in 0..4 {
			record(&pool, &reputation, now).await;
		}
		assert_eq!(
			service::auto_escalate(&pool, &reputation, 3, now)
				.await
				.unwrap(),
			None
		);
		assert_eq!(org_state(&pool, &reputation_org).await.restricted_at, None);

		let suspended = new_org(&fx, "abuse_suspended").await;
		sqlx::query("UPDATE organization SET status = 'suspended' WHERE id = $1")
			.bind(&suspended)
			.execute(&pool)
			.await
			.unwrap();
		let strong = event(&suspended, "blocked", true, Source::Api);
		record(&pool, &strong, now).await;
		assert_eq!(
			service::auto_escalate(&pool, &strong, 3, now)
				.await
				.unwrap(),
			None
		);
		assert_eq!(org_state(&pool, &suspended).await.restricted_at, None);
	})
	.await;
}

#[tokio::test]
async fn admins_restrict_and_lift() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let actor = fx.new_user("abuse_admin", "super-admin").await;
		let org = new_org(&fx, "abuse_manual").await;
		let now = now_utc();
		record(&pool, &event(&org, "allowed", false, Source::Api), now).await;

		// Validation first.
		let invalid = restrict_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(RestrictBody {
				message: " ".into(),
				reason: "x".repeat(501),
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(invalid.status, 422);

		let restricted = restrict_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(RestrictBody {
				message: "We paused sending while we review your recent campaigns.".into(),
				reason: "Lookalike bank domain".into(),
			}),
		)
		.await
		.unwrap()
		.0;
		assert!(restricted.success);
		let state = org_state(&pool, &org).await;
		assert_eq!(state.status, "suspended");
		assert_eq!(state.restricted_by.as_deref(), Some(actor.as_str()));
		assert_eq!(event_statuses(&pool, &org).await, vec!["actioned"]);

		let again = restrict_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(RestrictBody {
				message: "m".into(),
				reason: "r".into(),
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(again.status, 409);

		// An event after the restriction stays open until the lift.
		record(
			&pool,
			&event(&org, "blocked", false, Source::Api),
			now + Duration::seconds(1),
		)
		.await;
		let _ = lift_restriction(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(LiftBody {
				reason: "Customer verified".into(),
			}),
		)
		.await
		.unwrap();
		let state = org_state(&pool, &org).await;
		assert_eq!(state.status, "active");
		assert_eq!(state.restricted_at, None);
		assert_eq!(state.restricted_by, None);
		assert_eq!(state.restriction_message, None);
		assert!(!state.is_suspect);
		assert_eq!(state.suspect_category, None);
		assert_eq!(
			event_statuses(&pool, &org).await,
			vec!["actioned", "dismissed"]
		);

		let not_restricted = lift_restriction(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(LiftBody {
				reason: "again".into(),
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(not_restricted.status, 409);
		assert_eq!(
			fx.audit_actions(&org).await,
			vec![service::RESTRICTED_ACTION, service::LIFTED_ACTION]
		);

		let missing = restrict_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(format!("{}_missing", fx.tag)),
			JsonBody(RestrictBody {
				message: "m".into(),
				reason: "r".into(),
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(missing.status, 404);
	})
	.await;
}

#[tokio::test]
async fn a_restriction_rolls_back_when_the_audit_row_cannot_be_written() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let org = new_org(&fx, "abuse_rollback").await;
		let result = restrict_organization(
			State(fx.state.clone()),
			fx.ghost(),
			Path(org.clone()),
			JsonBody(RestrictBody {
				message: "m".into(),
				reason: "r".into(),
			}),
		)
		.await;
		assert!(result.is_err());
		let state = org_state(&pool, &org).await;
		assert_eq!(state.status, "active");
		assert_eq!(state.restricted_at, None);
	})
	.await;
}

#[tokio::test]
async fn events_are_dismissed_once() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let actor = fx.new_user("abuse_reviewer", "super-admin").await;
		let org = new_org(&fx, "abuse_dismiss").await;
		let id = record(
			&pool,
			&event(&org, "blocked", false, Source::Api),
			now_utc(),
		)
		.await;

		let _ = dismiss_event(
			State(fx.state.clone()),
			admin(&actor),
			Path(id.clone()),
			JsonBody(DismissBody {
				note: Some("Their own password reset".into()),
			}),
		)
		.await
		.unwrap();
		let (status, note, reviewer): (String, Option<String>, Option<String>) = sqlx::query_as(
			"SELECT status, review_note, reviewed_by FROM abuse_event WHERE id = $1",
		)
		.bind(&id)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!(status, "dismissed");
		assert_eq!(note.as_deref(), Some("Their own password reset"));
		assert_eq!(reviewer.as_deref(), Some(actor.as_str()));

		assert_eq!(
			service::dismiss(&pool, &id, &actor, None, now_utc())
				.await
				.unwrap(),
			DismissOutcome::NotOpen("dismissed".into())
		);
		let missing = dismiss_event(
			State(fx.state.clone()),
			admin(&actor),
			Path(format!("{}_nope", fx.tag)),
			JsonBody(DismissBody::default()),
		)
		.await
		.unwrap_err();
		assert_eq!(missing.status, 404);
		assert_eq!(fx.audit_actions(&id).await, vec![service::DISMISSED_ACTION]);
	})
	.await;
}

#[tokio::test]
async fn the_queue_and_event_list_show_open_and_restricted_orgs() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let actor = fx.new_user("abuse_queue", "super-admin").await;
		let org = new_org(&fx, "abuse_queue_org").await;
		let now = now_utc();
		record(&pool, &event(&org, "blocked", false, Source::Api), now).await;
		let mut phish = event(&org, "allowed", true, Source::Smtp);
		phish.reasons.extend([
			"phish:credential_form".to_string(),
			"phish:phrase:verify_account".to_string(),
		]);
		record(&pool, &phish, now).await;

		let queue = |status: QueueStatus| {
			let state = fx.state.clone();
			let actor = actor.clone();
			let tag = fx.tag.clone();
			async move {
				abuse_queue(
					State(state),
					admin(&actor),
					QueryParams(QueueQuery {
						status: Some(status),
						q: Some(tag),
						limit: Some(200),
						offset: None,
					}),
				)
				.await
				.unwrap()
				.0
			}
		};

		let open = queue(QueueStatus::Open).await;
		let item = open
			.items
			.iter()
			.find(|i| i.organization_id == org)
			.expect("org is queued");
		assert_eq!(item.open_events, 2);
		assert_eq!(item.high_events_24h, 1);
		assert!(item.strong_evidence);
		assert!(item.restricted.is_none());
		// `phish:` codes keep their signal; the detail after it is dropped.
		assert_eq!(
			item.top_reasons,
			vec![
				"credential_harvest",
				"phish:credential_form",
				"phish:phrase"
			]
		);
		assert!(item.risk_score.is_some());
		assert!(open.stats.open_orgs >= 1);
		assert!(queue(QueueStatus::Restricted).await.items.is_empty());

		service::restrict_by_admin(&pool, &org, &actor, "r", "m", now)
			.await
			.unwrap();
		assert!(queue(QueueStatus::Open).await.items.is_empty());
		let restricted = queue(QueueStatus::Restricted).await;
		assert_eq!(restricted.total, 1);
		let info = restricted.items[0].restricted.as_ref().unwrap();
		assert_eq!(info.message.as_deref(), Some("m"));
		assert_eq!(queue(QueueStatus::All).await.total, 1);

		let events = list_abuse_events(
			State(fx.state.clone()),
			admin(&actor),
			QueryParams(super::models::EventsQuery {
				organization_id: Some(org.clone()),
				status: Some(super::models::EventStatus::Actioned),
				severity: None,
				limit: None,
				offset: None,
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(events.total, 2);
		assert_eq!(
			events.items[0].organization_name.as_deref(),
			Some(org.as_str())
		);
		assert_eq!(events.items[0].urls[0], "https://paypa1-login.test/verify");
	})
	.await;
}

#[tokio::test]
async fn members_see_their_organizations_restriction() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let actor = fx.new_user("abuse_restrictor", "super-admin").await;
		let member = fx.new_user("abuse_member", "user").await;
		let outsider = fx.new_user("abuse_outsider", "user").await;
		let org = new_org(&fx, "abuse_member_org").await;
		fx.add_member(&org, &member, "owner").await;

		let view = |user: String| {
			let pool = pool.clone();
			let org = org.clone();
			async move {
				crate::routes::support::restriction_view(
					db::restriction_for_member(&pool, &org, &user)
						.await
						.unwrap(),
				)
			}
		};
		assert!(!view(member.clone()).await.restricted);

		service::restrict_by_admin(
			&pool,
			&org,
			&actor,
			"reason",
			"Paused for review.",
			now_utc(),
		)
		.await
		.unwrap();
		let restricted = view(member.clone()).await;
		assert!(restricted.restricted);
		assert_eq!(restricted.message.as_deref(), Some("Paused for review."));
		assert!(restricted.since.is_some());
		// Never another organization's restriction.
		assert!(!view(outsider).await.restricted);
	})
	.await;
}
