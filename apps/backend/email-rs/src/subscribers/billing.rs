//! `quota.warning`, published by `credits`.
//!
//! The TypeScript handler mailed hardcoded numbers ("8,000 of 10,000",
//! resets "Next Month") to `payload.email`, which `credits` publishes as an
//! empty string, on every send past 80%. This one only sends when the event
//! carries the real figures, and once per threshold (80/90/100%) and billing
//! period. `credits` must publish:
//!
//! ```json
//! { "organizationId": "org_…", "percentage": 82, "resourceType": "email_credits",
//!   "creditsUsed": 8200, "monthlyCredits": 10000, "periodEnd": "2027-01-01T00:00:00.000Z" }
//! ```
//!
//! With `organizationId` the mail goes to the organization's owners and
//! admins; a non-empty `email` is only used when no organization is named.
//! Until then every `quota.warning` is skipped with a warning.
//! (`payment.failed` and `trial.ending` are not handled: nothing publishes
//! them, see `subjects::REMOVED`.)

use super::{Ctx, address};
use crate::{
	db,
	dedup::{claim_once, release},
	errors::{Outcome, Skip, skip},
	format::{count, js_number, parse_iso, utc_date},
	models::{QuotaWarning, Recipient, present},
	render::{Template, contexts::QuotaWarningContext},
	subjects::{QUOTA_WARNING, queues},
	worker::Route,
};

/// A threshold is mailed once per billing period; periods are a month.
const DEDUP_TTL: u64 = 35 * 24 * 60 * 60;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::with_default_timeout(
		QUOTA_WARNING,
		queues::BILLING,
		ctx.clone(),
		quota_warning,
	)]
}

/// The threshold a usage percentage falls in.
pub fn threshold(percentage: f64) -> u32 {
	if percentage >= 100.0 {
		100
	} else if percentage >= 90.0 {
		90
	} else {
		80
	}
}

pub fn subject(percentage: f64, resource_type: &str) -> String {
	format!(
		"Usage Alert: {}% of your {resource_type} quota used",
		js_number(percentage)
	)
}

async fn quota_warning(ctx: Ctx, payload: QuotaWarning) -> anyhow::Result<Outcome> {
	let (Some(percentage), Some(used), Some(limit), Some(period_end)) = (
		payload.percentage,
		payload.credits_used,
		payload.monthly_credits.filter(|l| *l > 0.0),
		present(&payload.period_end).and_then(parse_iso),
	) else {
		return skip(Skip::InvalidPayload(
			"percentage / creditsUsed / monthlyCredits / periodEnd",
		));
	};
	let (recipients, scope) = match present(&payload.organization_id) {
		Some(organization_id) => (
			db::owners_and_admins(&ctx.db, organization_id).await?,
			organization_id,
		),
		None => match address(&payload.email) {
			Some(email) => (
				vec![Recipient {
					email: email.to_string(),
					name: String::new(),
				}],
				email,
			),
			None => return skip(Skip::InvalidPayload("organizationId or email")),
		},
	};
	if recipients.is_empty() {
		return skip(Skip::NoRecipients);
	}
	let key = format!(
		"email:quota-warning:{scope}:{}:{}",
		threshold(percentage),
		period_end.timestamp()
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let resource_type = present(&payload.resource_type).unwrap_or("email");
	let mut sent = 0;
	let mut last_error = None;
	for recipient in &recipients {
		let context = QuotaWarningContext {
			full_name: Some(
				Some(recipient.name.as_str())
					.filter(|n| !n.is_empty())
					.unwrap_or("User")
					.to_string(),
			),
			percent_used: percentage,
			emails_sent: count(used),
			emails_limit: count(limit),
			reset_date: utc_date(period_end),
			upgrade_url: ctx.url("/dashboard/settings/billing/plans"),
			dashboard_url: ctx.url("/dashboard"),
			base_url: ctx.config.base_url.clone(),
		};
		match ctx
			.deliver(
				Template::QuotaWarning,
				&context,
				"support",
				&format!("{} Support", ctx.app_name),
				&recipient.email,
				subject(percentage, resource_type),
			)
			.await
		{
			Ok(()) => sent += 1,
			Err(error) => {
				tracing::error!(
					error = format!("{error:#}"),
					"Failed to send quota warning email"
				);
				last_error = Some(error);
			}
		}
	}
	match last_error {
		Some(error) if sent == 0 => {
			release(&ctx.cache, &key).await;
			Err(error)
		}
		_ => Ok(Outcome::Sent(sent)),
	}
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::subscribers::tests::{FakeMailer, context};

	#[test]
	fn thresholds_and_subject() {
		assert_eq!(threshold(80.0), 80);
		assert_eq!(threshold(89.9), 80);
		assert_eq!(threshold(90.0), 90);
		assert_eq!(threshold(130.0), 100);
		assert_eq!(
			subject(82.0, "email_credits"),
			"Usage Alert: 82% of your email_credits quota used"
		);
	}

	#[tokio::test]
	async fn todays_credits_payload_sends_nothing() {
		let mailer = Arc::new(FakeMailer::default());
		let payload: QuotaWarning =
			serde_json::from_str(r#"{"email":"","percentage":82,"resourceType":"email_credits"}"#)
				.unwrap();
		let outcome = quota_warning(context(mailer.clone()), payload)
			.await
			.unwrap();
		assert!(matches!(outcome, Outcome::Skipped(Skip::InvalidPayload(_))));
		assert!(mailer.sent.lock().unwrap().is_empty());
	}
}
