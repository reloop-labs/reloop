//! `startup.application.approved`, published by `admin`.

use super::{Ctx, address};
use crate::{
	dedup::{claim_once, release},
	errors::{Outcome, Skip, skip},
	models::{StartupApplicationApproved, present},
	render::{Template, contexts::StartupApprovedContext},
	subjects::{STARTUP_APPLICATION_APPROVED, queues},
	worker::Route,
};

const DEDUP_TTL: u64 = 60;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::with_default_timeout(
		STARTUP_APPLICATION_APPROVED,
		queues::STARTUP,
		ctx.clone(),
		startup_approved,
	)]
}

async fn startup_approved(
	ctx: Ctx,
	payload: StartupApplicationApproved,
) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	let Some(application_id) = present(&payload.application_id) else {
		return skip(Skip::InvalidPayload("applicationId"));
	};
	let key = format!("email:startup-approved:{application_id}");
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let context = StartupApprovedContext {
		full_name: present(&payload.full_name).map(str::to_string),
		company: present(&payload.company).map(str::to_string),
		email: Some(to.to_string()),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::StartupApproved,
			&context,
			"startups",
			&format!("{} Startups", ctx.app_name),
			to,
			format!("Your {} for Startups application is approved", ctx.app_name),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}
