//! `invite.created` and `organization.joined`, published by `packages/auth`.
//!
//! Inviter and organization names are chosen by users and appear in the
//! From display name and the subject; the mailer strips control characters,
//! quotes and angle brackets from both and caps their length, so they can
//! neither add headers nor change the address the From parses to.

use super::{Ctx, address};
use crate::{
	db,
	dedup::{claim_once, release},
	errors::{Outcome, Skip, skip},
	links,
	models::{InviteCreated, OrganizationJoined, present},
	render::{
		Template,
		contexts::{InviteContext, OrgJoinedContext},
	},
	subjects::{INVITE_CREATED, ORGANIZATION_JOINED, queues},
	worker::Route,
};

const DEDUP_TTL: u64 = 60;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![
		Route::with_default_timeout(INVITE_CREATED, queues::ORG, ctx.clone(), invite),
		Route::with_default_timeout(ORGANIZATION_JOINED, queues::ORG, ctx.clone(), org_joined),
	]
}

async fn invite(ctx: Ctx, payload: InviteCreated) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	let Some(team) = present(&payload.organization_name) else {
		return skip(Skip::InvalidPayload("organizationName"));
	};
	let Some(link) = present(&payload.invite_link) else {
		return skip(Skip::InvalidPayload("inviteLink"));
	};
	if !links::is_trusted(link, &ctx.config.base_url) {
		return skip(Skip::UntrustedLink);
	}
	let key = format!(
		"email:invite:{}:{}",
		payload.email.as_deref().unwrap_or_default(),
		payload.organization_name.as_deref().unwrap_or_default()
	);
	// An explicit resend bypasses dedup.
	let claimed = claim_once(&ctx.cache, &key, DEDUP_TTL).await;
	if !claimed && payload.is_resend != Some(true) {
		return skip(Skip::Duplicate);
	}
	let inviter = present(&payload.inviter_name).unwrap_or_default();
	let context = InviteContext {
		invitee_name: to.split('@').next().map(str::to_string),
		inviter_name: inviter.to_string(),
		inviter_email: payload.inviter_email.clone().unwrap_or_default(),
		team_name: team.to_string(),
		invite_url: link.to_string(),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::Invite,
			&context,
			"invites",
			&format!("{inviter} via {}", ctx.app_name),
			to,
			format!("Join {team} on {}", ctx.app_name),
		)
		.await;
	if sent.is_err() && claimed {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

async fn org_joined(ctx: Ctx, payload: OrganizationJoined) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.user_email) else {
		return skip(Skip::InvalidPayload("userEmail"));
	};
	// The name from the database when the payload says which organization,
	// so a spoofed `orgName` cannot reach the From line.
	let stored_name = match present(&payload.organization_id) {
		Some(id) => db::organization_name(&ctx.db, id).await?,
		None => None,
	};
	let Some(org_name) = stored_name
		.as_deref()
		.or_else(|| present(&payload.org_name))
		.map(str::to_string)
	else {
		return skip(Skip::InvalidPayload("orgName"));
	};
	let key = format!(
		"email:org_joined:{}:{}",
		payload.user_email.as_deref().unwrap_or_default(),
		payload.org_name.as_deref().unwrap_or_default()
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let context = OrgJoinedContext {
		member_name: present(&payload.member_name).map(str::to_string),
		org_name: org_name.clone(),
		role: payload.role.clone().unwrap_or_default(),
		inviter_name: payload.inviter_name.clone().unwrap_or_default(),
		dashboard_url: ctx.url("/dashboard"),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::OrgJoined,
			&context,
			"org",
			&format!("{org_name} via {}", ctx.app_name),
			to,
			format!("You're now part of the {org_name} team!"),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::subscribers::tests::{FakeMailer, context};

	#[tokio::test]
	async fn invites_with_foreign_links_are_never_sent() {
		let mailer = Arc::new(FakeMailer::default());
		let ctx = context(mailer.clone());
		for link in [
			"https://evil.test/signup",
			"http://reloop.test/x",
			"javascript:alert(1)",
		] {
			let payload = InviteCreated {
				email: Some("bob@example.com".into()),
				organization_name: Some("Acme".into()),
				invite_link: Some(link.into()),
				inviter_name: Some("Eve".into()),
				..Default::default()
			};
			assert_eq!(
				invite(ctx.clone(), payload).await.unwrap(),
				Outcome::Skipped(Skip::UntrustedLink)
			);
		}
		assert!(mailer.sent.lock().unwrap().is_empty());
	}
}
