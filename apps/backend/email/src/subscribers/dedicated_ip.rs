//! `sending_ip.dedicated.owner_notified`, published by `admin` when an admin
//! tells an organization its dedicated IP is ready.

use super::{Ctx, address};
use crate::{
	db,
	dedup::{claim_once, release},
	errors::{Outcome, Skip, skip},
	models::{DedicatedIpOwnerNotified, present},
	render::{
		Template,
		contexts::{DedicatedIpAssignedContext, Warmup, WarmupOverflow},
	},
	subjects::{DEDICATED_IP_OWNER_NOTIFIED, queues},
	worker::Route,
};

/// Guards a double click; an admin can re-notify after a minute.
const DEDUP_TTL: u64 = 60;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::with_default_timeout(
		DEDICATED_IP_OWNER_NOTIFIED,
		queues::DEDICATED_IP,
		ctx.clone(),
		owner_notified,
	)]
}

fn warmup(payload: &DedicatedIpOwnerNotified) -> Option<Warmup> {
	let warmup = payload.warmup.as_ref()?;
	let overflow = match warmup.overflow.as_str() {
		"shared" => WarmupOverflow::Shared,
		"defer" => WarmupOverflow::Defer,
		_ => return None,
	};
	Some(Warmup {
		day: warmup.day.into(),
		total_days: warmup.total_days.into(),
		overflow,
	})
}

async fn owner_notified(ctx: Ctx, payload: DedicatedIpOwnerNotified) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.owner_email) else {
		return skip(Skip::InvalidPayload("ownerEmail"));
	};
	let (Some(assignment_id), Some(organization_id)) = (
		present(&payload.assignment_id),
		present(&payload.organization_id),
	) else {
		return skip(Skip::InvalidPayload("assignmentId / organizationId"));
	};
	// The recipient must belong to the organization, and its name in the
	// From/subject comes from the database.
	let Some(organization_name) = db::organization_name(&ctx.db, organization_id).await? else {
		return skip(Skip::NotFound("organization"));
	};
	if db::member_by_email(&ctx.db, organization_id, to)
		.await?
		.is_none()
	{
		return skip(Skip::NotFound("recipient in this organization"));
	}
	let key = format!("email:dedicated-ip-notified:{assignment_id}");
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let context = DedicatedIpAssignedContext {
		full_name: present(&payload.owner_name).map(str::to_string),
		organization_name: organization_name.clone(),
		address: payload.address.clone().unwrap_or_default(),
		hostname: payload.hostname.clone().unwrap_or_default(),
		warmup: warmup(&payload),
		dashboard_url: ctx.url("/dashboard/settings/dedicated-ip"),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::DedicatedIpAssigned,
			&context,
			"support",
			&ctx.app_name,
			to,
			format!("{organization_name} now has a dedicated sending IP"),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}
