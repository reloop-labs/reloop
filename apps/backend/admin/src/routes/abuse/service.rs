//! Restricting and lifting organizations, shared by the admin routes and the
//! `abuse.suspected` subscriber. Each change, the events it closes and its
//! `admin_audit_log` row commit in one transaction on the locked
//! organization row, so concurrent events restrict at most once. Bus events
//! are published after the commit, best-effort.

use chrono::{DateTime, Duration, Timelike, Utc};
use reloop_service::bus::{Bus, events};
use serde_json::json;
use sqlx::PgPool;

use super::{
	db::{self, NewAbuseEvent},
	models::EventStatus,
	rules::{self, AUTO_ACTOR, Trigger},
};
use crate::audit::AdminAuditEntry;

pub const RESTRICTED_ACTION: &str = "organization.abuse.restricted";
pub const LIFTED_ACTION: &str = "organization.abuse.lifted";
pub const DISMISSED_ACTION: &str = "abuse_event.dismissed";

/// Now, in UTC with millisecond precision.
pub fn now_utc() -> DateTime<Utc> {
	let now = Utc::now();
	now.with_nanosecond(now.nanosecond() / 1_000_000 * 1_000_000)
		.unwrap_or(now)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestrictOutcome {
	Restricted { restricted_at: DateTime<Utc> },
	NotFound,
	AlreadyRestricted,
	Deleted,
}

/// Who restricts, and what is recorded.
struct Restriction<'a> {
	/// `None` for an automatic restriction.
	admin_user_id: Option<&'a str>,
	reason: &'a str,
	message: &'a str,
	reasons: &'a [String],
	evidence: &'a [String],
}

async fn apply_restriction(
	conn: &mut sqlx::PgConnection,
	organization_id: &str,
	previous_status: &str,
	restriction: &Restriction<'_>,
	now: DateTime<Utc>,
) -> sqlx::Result<u64> {
	let restricted_by = restriction.admin_user_id.unwrap_or(AUTO_ACTOR);
	db::restrict_org(
		conn,
		organization_id,
		restricted_by,
		restriction.reason,
		restriction.message,
		now,
	)
	.await?;
	let actioned = db::close_open_events(
		conn,
		organization_id,
		EventStatus::Actioned,
		restricted_by,
		None,
		now,
	)
	.await?;
	let entry = match restriction.admin_user_id {
		Some(admin) => AdminAuditEntry::new(admin, RESTRICTED_ACTION, "organization"),
		None => AdminAuditEntry::system(RESTRICTED_ACTION, "organization"),
	};
	entry
		.resource(organization_id)
		.organization(organization_id)
		.metadata(json!({
			"source": if restriction.admin_user_id.is_some() { "admin" } else { "auto" },
			"reason": restriction.reason,
			"message": restriction.message,
			"reasons": restriction.reasons,
			"evidence": restriction.evidence,
			"previousStatus": previous_status,
			"actionedEvents": actioned,
		}))
		.write(&mut *conn)
		.await?;
	Ok(actioned)
}

/// A platform admin restricts an organization (any status but `deleted`).
pub async fn restrict_by_admin(
	pool: &PgPool,
	organization_id: &str,
	admin_user_id: &str,
	reason: &str,
	message: &str,
	now: DateTime<Utc>,
) -> sqlx::Result<RestrictOutcome> {
	let mut tx = pool.begin().await?;
	let Some(org) = db::lock_org(&mut tx, organization_id).await? else {
		return Ok(RestrictOutcome::NotFound);
	};
	if org.restricted_at.is_some() {
		return Ok(RestrictOutcome::AlreadyRestricted);
	}
	if org.status == "deleted" {
		return Ok(RestrictOutcome::Deleted);
	}
	apply_restriction(
		&mut tx,
		organization_id,
		&org.status,
		&Restriction {
			admin_user_id: Some(admin_user_id),
			reason,
			message,
			reasons: &[],
			evidence: &[],
		},
		now,
	)
	.await?;
	tx.commit().await?;
	Ok(RestrictOutcome::Restricted { restricted_at: now })
}

/// An automatic restriction that just committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoRestriction {
	pub reason: String,
	pub trigger: Trigger,
}

/// After `event` is stored: restricts its organization when it is active,
/// not restricted yet and the event (or the hour's blocked sends) warrants
/// it. `None` when nothing changed.
pub async fn auto_escalate(
	pool: &PgPool,
	event: &NewAbuseEvent,
	threshold: i64,
	now: DateTime<Utc>,
) -> sqlx::Result<Option<AutoRestriction>> {
	let phishing_block = rules::is_phishing_block(event.action, &event.evidence);
	if rules::escalation_trigger(
		event.source,
		event.strong_evidence,
		phishing_block,
		i64::MAX,
		threshold,
	)
	.is_none()
	{
		return Ok(None);
	}
	let mut tx = pool.begin().await?;
	let Some(org) = db::lock_org(&mut tx, &event.organization_id).await? else {
		return Ok(None);
	};
	if org.status != "active" || org.restricted_at.is_some() {
		return Ok(None);
	}
	let blocked = if event.strong_evidence {
		0
	} else {
		db::count_open_phishing_blocks(&mut tx, &event.organization_id, now - Duration::hours(1))
			.await?
	};
	let Some(trigger) = rules::escalation_trigger(
		event.source,
		event.strong_evidence,
		phishing_block,
		blocked,
		threshold,
	) else {
		return Ok(None);
	};
	let reason = rules::auto_reason(&trigger, &event.evidence);
	apply_restriction(
		&mut tx,
		&event.organization_id,
		&org.status,
		&Restriction {
			admin_user_id: None,
			reason: &reason,
			message: rules::DEFAULT_CUSTOMER_MESSAGE,
			reasons: &event.reasons,
			evidence: &event.evidence,
		},
		now,
	)
	.await?;
	tx.commit().await?;
	Ok(Some(AutoRestriction { reason, trigger }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiftOutcome {
	Lifted,
	NotFound,
	/// Neither restricted nor suspended.
	NotRestricted,
}

/// What [`end_restriction`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedRestriction {
	/// The organization had an abuse restriction (publish
	/// `organization.unrestricted` after the commit).
	pub was_restricted: bool,
	pub dismissed_events: u64,
}

/// Inside a transaction that reactivates `organization_id` (abuse lift,
/// console status change, spam unblock): clears its restriction columns
/// and the phishing suspect flag the restriction set, and dismisses its
/// open abuse events so they neither stay in the queue nor count toward
/// the next automatic restriction. Leaves `status` to the caller.
pub async fn end_restriction(
	conn: &mut sqlx::PgConnection,
	organization_id: &str,
	actor_user_id: &str,
	note: Option<&str>,
	now: DateTime<Utc>,
) -> sqlx::Result<EndedRestriction> {
	let was_restricted = db::is_restricted(&mut *conn, organization_id).await?;
	db::clear_restriction(&mut *conn, organization_id, now).await?;
	let dismissed_events = db::close_open_events(
		conn,
		organization_id,
		EventStatus::Dismissed,
		actor_user_id,
		note,
		now,
	)
	.await?;
	Ok(EndedRestriction {
		was_restricted,
		dismissed_events,
	})
}

/// A platform admin lifts a restriction (or a suspension): the
/// organization is active again, its suspect flag is cleared and its open
/// events are dismissed.
pub async fn lift(
	pool: &PgPool,
	organization_id: &str,
	admin_user_id: &str,
	reason: &str,
	now: DateTime<Utc>,
) -> sqlx::Result<LiftOutcome> {
	let mut tx = pool.begin().await?;
	let Some(org) = db::lock_org(&mut tx, organization_id).await? else {
		return Ok(LiftOutcome::NotFound);
	};
	if org.restricted_at.is_none() && org.status != "suspended" {
		return Ok(LiftOutcome::NotRestricted);
	}
	let dismissed = end_restriction(&mut tx, organization_id, admin_user_id, Some(reason), now)
		.await?
		.dismissed_events;
	db::lift_org(&mut tx, organization_id, now).await?;
	AdminAuditEntry::new(admin_user_id, LIFTED_ACTION, "organization")
		.resource(organization_id)
		.organization(organization_id)
		.metadata(json!({
			"reason": reason,
			"previousStatus": org.status,
			"restrictedAt": org.restricted_at.as_ref().map(crate::models::iso_utc),
			"restrictedBy": org.restricted_by,
			"dismissedEvents": dismissed,
		}))
		.write(&mut *tx)
		.await?;
	tx.commit().await?;
	Ok(LiftOutcome::Lifted)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DismissOutcome {
	Dismissed,
	NotFound,
	/// Already dismissed or actioned.
	NotOpen(String),
}

pub async fn dismiss(
	pool: &PgPool,
	event_id: &str,
	admin_user_id: &str,
	note: Option<&str>,
	now: DateTime<Utc>,
) -> sqlx::Result<DismissOutcome> {
	let mut tx = pool.begin().await?;
	let Some((organization_id, status)) = db::lock_event(&mut tx, event_id).await? else {
		return Ok(DismissOutcome::NotFound);
	};
	if status != EventStatus::Open.as_str() {
		return Ok(DismissOutcome::NotOpen(status));
	}
	db::dismiss_event(&mut tx, event_id, admin_user_id, note, now).await?;
	AdminAuditEntry::new(admin_user_id, DISMISSED_ACTION, "abuse_event")
		.resource(event_id)
		.organization(&organization_id)
		.metadata(json!({ "note": note }))
		.write(&mut *tx)
		.await?;
	tx.commit().await?;
	Ok(DismissOutcome::Dismissed)
}

/// `organization.restricted`, after the restriction committed.
pub async fn publish_restricted(
	bus: &Bus,
	organization_id: &str,
	message: &str,
	source: &str,
	reasons: &[String],
	now: DateTime<Utc>,
) {
	let payload = json!({
		"organizationId": organization_id,
		"message": message,
		"source": source,
		"reasons": reasons,
		"timestamp": crate::models::iso_utc(&now),
	});
	if let Err(error) = bus.publish(events::ORGANIZATION_RESTRICTED, &payload).await {
		tracing::warn!(
			organization_id,
			error = %format!("{error:#}"),
			"Failed to publish organization.restricted"
		);
	}
}

/// `organization.unrestricted`, after the lift committed.
pub async fn publish_unrestricted(bus: &Bus, organization_id: &str, now: DateTime<Utc>) {
	let payload = json!({
		"organizationId": organization_id,
		"source": "admin",
		"timestamp": crate::models::iso_utc(&now),
	});
	if let Err(error) = bus
		.publish(events::ORGANIZATION_UNRESTRICTED, &payload)
		.await
	{
		tracing::warn!(
			organization_id,
			error = %format!("{error:#}"),
			"Failed to publish organization.unrestricted"
		);
	}
}
