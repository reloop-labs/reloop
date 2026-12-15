//! The `plan` object `/v1/usage` and `/v1/plan` share.

use reloop_service::{
	billing::{base_price_usd, plan_display_name},
	org_plan::OrgBillingRow,
};

use crate::models::credits::{Entitlements, UsagePlan};

const MB: i64 = 1024 * 1024;

/// `Math.round(bytes / (1024 * 1024))` for non-negative sizes.
pub fn bytes_to_rounded_mb(bytes: i64) -> i64 {
	if bytes <= 0 {
		return 0;
	}
	(bytes + MB / 2) / MB
}

/// The plan's entitlements, with `max_attachment_bytes` as given (the
/// self-hosted cap in `/v1/usage`).
pub fn entitlements(billing: &OrgBillingRow, max_attachment_bytes: i64) -> Entitlements {
	let plan = &billing.plan;
	Entitlements {
		monthly_emails: plan.monthly_emails.into(),
		daily_email_limit: plan.daily_email_limit.map(i64::from),
		overage_enabled: plan.overage_enabled,
		max_agent_inboxes: plan.max_agent_inboxes.into(),
		max_webhooks: plan.max_webhooks.into(),
		max_custom_domains: plan.max_custom_domains.into(),
		max_attachment_bytes,
		data_retention_days: plan.data_retention_days.into(),
		dedicated_ip_count: plan.dedicated_ip_count.into(),
		max_smtp_providers: plan.max_smtp_providers.into(),
	}
}

pub fn usage_plan(billing: &OrgBillingRow, max_attachment_bytes: i64) -> UsagePlan {
	let plan = &billing.plan;
	UsagePlan {
		id: plan.plan_id.as_str().to_string(),
		name: plan_display_name(plan.plan_id).to_string(),
		monthly_credits: plan.monthly_emails.into(),
		base_price_usd: base_price_usd(plan.plan_id),
		billing_cycle: billing.subscription.billing_cycle.clone(),
		rate_per_second: 10,
		rate_per_minute: plan.daily_email_limit.map_or(0, i64::from),
		rate_per_hour: 5000,
		max_attachment_size_mb: bytes_to_rounded_mb(max_attachment_bytes),
		overage_limit: if plan.overage_enabled { -1 } else { 0 },
		entitlements: entitlements(billing, max_attachment_bytes),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn megabytes_round_like_math_round() {
		assert_eq!(bytes_to_rounded_mb(MB), 1);
		assert_eq!(bytes_to_rounded_mb(5 * MB), 5);
		assert_eq!(bytes_to_rounded_mb(MB + MB / 2), 2);
		assert_eq!(bytes_to_rounded_mb(MB + MB / 2 - 1), 1);
		assert_eq!(bytes_to_rounded_mb(0), 0);
	}
}
