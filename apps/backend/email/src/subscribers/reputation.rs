//! `reputation.notice`, published by `logs` when a sending domain's bounce
//! or complaint rate escalates. Goes to every owner and admin; the
//! organization and domain names come from the database, not the payload.

use super::Ctx;
use crate::{
	config::REPUTATION_HANDLER_TIMEOUT,
	db,
	dedup::claim_once,
	errors::{Outcome, Skip, skip},
	format::{count, parse_iso, rate, utc_datetime},
	models::{ReputationNotice, present},
	render::{
		Template,
		contexts::{NoticeReason, ReputationNoticeContext},
	},
	subjects::{REPUTATION_NOTICE, queues},
	worker::Route,
};

const DEDUP_TTL: u64 = 3600;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	// One run mails every owner and admin in turn; give it room.
	vec![Route::new(
		REPUTATION_NOTICE,
		queues::REPUTATION,
		REPUTATION_HANDLER_TIMEOUT,
		ctx.clone(),
		reputation_notice,
	)]
}

fn reason(value: Option<&str>) -> Option<NoticeReason> {
	match value? {
		"bounce_rate" => Some(NoticeReason::BounceRate),
		"complaint_rate" => Some(NoticeReason::ComplaintRate),
		"duplicate_burst" => Some(NoticeReason::DuplicateBurst),
		_ => None,
	}
}

/// `reputationNoticeSubject`.
pub fn subject(domain: &str, level: u8, reason: NoticeReason, rates: [f64; 4]) -> String {
	let [
		bounce_rate,
		complaint_rate,
		bounce_block_rate,
		complaint_block_rate,
	] = rates;
	let is_complaint = reason == NoticeReason::ComplaintRate;
	let metric = if is_complaint {
		"spam complaint rate"
	} else {
		"bounce rate"
	};
	let current = rate(if is_complaint {
		complaint_rate
	} else {
		bounce_rate
	});
	let limit = rate(if is_complaint {
		complaint_block_rate
	} else {
		bounce_block_rate
	});
	match level {
		1 => format!("Heads-up: {domain}'s {metric} is {current}"),
		2 => format!("Warning: {domain}'s {metric} is {current} and rising"),
		3 => format!("Final warning: {domain} pauses at a {limit} {metric} (it's at {current})"),
		_ => format!("Sending paused for {domain}: {metric} reached {current}"),
	}
}

async fn reputation_notice(ctx: Ctx, payload: ReputationNotice) -> anyhow::Result<Outcome> {
	let (Some(notice_id), Some(organization_id), Some(domain_id)) = (
		present(&payload.notice_id),
		present(&payload.organization_id),
		present(&payload.domain_id),
	) else {
		return skip(Skip::InvalidPayload("noticeId / organizationId / domainId"));
	};
	let Some(level) = payload
		.level
		.filter(|l| (1.0..=4.0).contains(l) && l.fract() == 0.0)
	else {
		return skip(Skip::InvalidPayload("level"));
	};
	let level = level as u8;
	let Some(reason) = reason(payload.reason.as_deref()) else {
		return skip(Skip::InvalidPayload("reason"));
	};
	let key = format!("email:reputation-notice:{notice_id}");
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let Some(organization_name) = db::organization_name(&ctx.db, organization_id).await? else {
		return skip(Skip::NotFound("organization"));
	};
	let Some(domain) = db::domain_in_organization(&ctx.db, domain_id, organization_id).await?
	else {
		return skip(Skip::NotFound("domain"));
	};
	let recipients = db::owners_and_admins(&ctx.db, organization_id).await?;
	if recipients.is_empty() {
		return skip(Skip::NoRecipients);
	}

	let rates = [
		payload.bounce_rate.unwrap_or_default(),
		payload.complaint_rate.unwrap_or_default(),
		payload.bounce_block_rate.unwrap_or_default(),
		payload.complaint_block_rate.unwrap_or_default(),
	];
	let subject = subject(&domain.domain, level, reason, rates);
	let dashboard_url = if reason == NoticeReason::ComplaintRate {
		ctx.url("/dashboard/metrics")
	} else {
		ctx.url("/dashboard/emails?status=bounced")
	};
	let paused_until = present(&payload.paused_until)
		.and_then(parse_iso)
		.map(utc_datetime);

	let mut sent = 0;
	for recipient in &recipients {
		let context = ReputationNoticeContext {
			full_name: Some(recipient.name.clone()).filter(|n| !n.is_empty()),
			organization_name: organization_name.clone(),
			domain: domain.domain.clone(),
			level,
			reason,
			sent: count(payload.sent.unwrap_or_default()),
			bounced: count(payload.bounced.unwrap_or_default()),
			complaint: count(payload.complaint.unwrap_or_default()),
			bounce_rate: rates[0],
			complaint_rate: rates[1],
			bounce_block_rate: rates[2],
			complaint_block_rate: rates[3],
			paused_until: paused_until.clone(),
			dashboard_url: dashboard_url.clone(),
			base_url: ctx.config.base_url.clone(),
		};
		// One failed recipient does not stop the others (as in TypeScript,
		// where the claim is also kept: a re-publish would re-mail everyone).
		match ctx
			.deliver(
				Template::ReputationNotice,
				&context,
				"support",
				&ctx.app_name,
				&recipient.email,
				subject.clone(),
			)
			.await
		{
			Ok(()) => sent += 1,
			Err(error) => tracing::error!(
				error = format!("{error:#}"),
				organization_id,
				"Failed to send reputation notice email"
			),
		}
	}
	Ok(Outcome::Sent(sent))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn subjects_match_the_template_helper() {
		let rates = [0.061728, 0.0024, 0.05, 0.003];
		assert_eq!(
			subject("acme.com", 1, NoticeReason::BounceRate, rates),
			"Heads-up: acme.com's bounce rate is 6.2%"
		);
		assert_eq!(
			subject("acme.com", 2, NoticeReason::ComplaintRate, rates),
			"Warning: acme.com's spam complaint rate is 0.24% and rising"
		);
		assert_eq!(
			subject("acme.com", 3, NoticeReason::BounceRate, rates),
			"Final warning: acme.com pauses at a 5.0% bounce rate (it's at 6.2%)"
		);
		assert_eq!(
			subject("acme.com", 4, NoticeReason::DuplicateBurst, rates),
			"Sending paused for acme.com: bounce rate reached 6.2%"
		);
	}

	#[test]
	fn reasons_parse_strictly() {
		assert_eq!(
			reason(Some("complaint_rate")),
			Some(NoticeReason::ComplaintRate)
		);
		assert_eq!(reason(Some("other")), None);
		assert_eq!(reason(None), None);
	}
}
