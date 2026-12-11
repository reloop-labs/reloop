//! Send-time re-check (`lib/campaign/membership.ts`). A campaign can run for
//! hours after its snapshot (40 recipients a minute), so someone who
//! unsubscribed, left the group or channel, was deleted or got suppressed in
//! the meantime must not be emailed. Every query names the organization.

use sqlx::{FromRow, PgPool};

use super::{
	audience::{ContactState, SkipReason, skip_reason_for_contact},
	model::SendCampaign,
};

#[derive(FromRow)]
struct ContactRow {
	status: String,
	suppression_reason: Option<String>,
	deleted: bool,
}

impl From<ContactRow> for ContactState {
	fn from(row: ContactRow) -> Self {
		Self {
			status: row.status,
			suppression_reason: row.suppression_reason,
			deleted: row.deleted,
		}
	}
}

/// Pure part: given every contact of the organization that has this
/// address, the reason to skip it (blocks and auto-suppression apply even
/// to a soft-deleted contact; an unsubscribe applies whenever a live contact
/// has the address, which also covers a CSV recipient who became an
/// unsubscribed contact after the snapshot).
pub fn reason_by_address(contacts: &[ContactState]) -> Option<SkipReason> {
	if contacts.iter().any(|c| c.status == "blocked") {
		return Some(SkipReason::Blocked);
	}
	if contacts.iter().any(|c| c.suppression_reason.is_some()) {
		return Some(SkipReason::Suppressed);
	}
	contacts
		.iter()
		.filter(|c| !c.deleted)
		.find_map(skip_reason_for_contact)
}

/// Why `recipient` must not be emailed now, if at all.
///
/// Differs from TS in one way: the address lookup matches `lower(email)`,
/// so a contact stored with capitals (`A@x.com`) still blocks a send to
/// `a@x.com`. TS matched the stored text exactly and missed it.
pub async fn send_time_skip_reason(
	db: &PgPool,
	campaign: &SendCampaign,
	email: &str,
	contact_id: Option<&str>,
) -> sqlx::Result<Option<SkipReason>> {
	let org = &campaign.organization_id;
	let by_email: Vec<ContactRow> = sqlx::query_as(
		"SELECT status::text AS status, suppression_reason::text AS suppression_reason,
		        deleted_at IS NOT NULL AS deleted
		 FROM contact WHERE organization_id = $1 AND lower(email) = $2
		 LIMIT 8",
	)
	.bind(org)
	.bind(email.trim().to_lowercase())
	.fetch_all(db)
	.await?;
	let by_email: Vec<ContactState> = by_email.into_iter().map(Into::into).collect();
	if let Some(reason) = reason_by_address(&by_email) {
		return Ok(Some(reason));
	}

	if campaign.audience_type == "csv" {
		return Ok(None);
	}

	// List audiences (all / group / channel) only ever email contacts. The
	// contact_id FK is ON DELETE SET NULL, so a missing id means the contact
	// was hard-deleted after the snapshot.
	let Some(contact_id) = contact_id else {
		return Ok(Some(SkipReason::Unsubscribed));
	};
	let contact: Option<ContactRow> = sqlx::query_as(
		"SELECT status::text AS status, suppression_reason::text AS suppression_reason,
		        deleted_at IS NOT NULL AS deleted
		 FROM contact WHERE id = $1 AND organization_id = $2",
	)
	.bind(contact_id)
	.bind(org)
	.fetch_optional(db)
	.await?;
	let Some(contact) = contact else {
		return Ok(Some(SkipReason::Unsubscribed));
	};
	if let Some(reason) = skip_reason_for_contact(&contact.into()) {
		return Ok(Some(reason));
	}

	let member_sql = match campaign.audience_type.as_str() {
		"group" => {
			"SELECT EXISTS (
			   SELECT 1 FROM contact_group cg JOIN \"group\" g ON g.id = cg.group_id
			   WHERE cg.contact_id = $1 AND cg.group_id = $2 AND cg.organization_id = $3
			     AND cg.deleted_at IS NULL AND g.organization_id = $3 AND g.deleted_at IS NULL
			 )"
		}
		"channel" => {
			"SELECT EXISTS (
			   SELECT 1 FROM channel_subscription cs JOIN channel ch ON ch.id = cs.channel_id
			   WHERE cs.contact_id = $1 AND cs.channel_id = $2 AND cs.organization_id = $3
			     AND cs.status = 'enrolled' AND cs.deleted_at IS NULL
			     AND ch.organization_id = $3 AND ch.deleted_at IS NULL
			 )"
		}
		_ => return Ok(None),
	};
	let Some(target) = campaign.audience_target_id.as_deref() else {
		return Ok(Some(SkipReason::Unsubscribed));
	};
	let member: bool = sqlx::query_scalar(member_sql)
		.bind(contact_id)
		.bind(target)
		.bind(org)
		.fetch_one(db)
		.await?;
	Ok((!member).then_some(SkipReason::Unsubscribed))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn c(status: &str, suppression: Option<&str>, deleted: bool) -> ContactState {
		ContactState {
			status: status.into(),
			suppression_reason: suppression.map(Into::into),
			deleted,
		}
	}

	#[test]
	fn blocks_and_suppression_apply_even_to_deleted_contacts() {
		assert_eq!(
			reason_by_address(&[c("blocked", None, true)]),
			Some(SkipReason::Blocked)
		);
		assert_eq!(
			reason_by_address(&[c("subscribed", Some("spam_complaint"), true)]),
			Some(SkipReason::Suppressed)
		);
	}

	#[test]
	fn unsubscribes_apply_only_to_live_contacts() {
		assert_eq!(reason_by_address(&[c("unsubscribed", None, true)]), None);
		assert_eq!(
			reason_by_address(&[c("subscribed", None, false), c("unsubscribed", None, false)]),
			Some(SkipReason::Unsubscribed)
		);
		assert_eq!(reason_by_address(&[]), None);
	}
}
