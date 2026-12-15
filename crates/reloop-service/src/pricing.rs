//! Plan catalog and plan changes, a port of `@reloop/pricing`'s
//! `catalog.ts` (`PlanId`, `PlanLimits`, `getPlanLimits`, `applyPlanChange`).
//! Keep the numbers in sync with `packages/pricing/src/catalog.ts`.
//!
//! An organization's plan is stored as JSON (`PlanLimits`, camelCase) and
//! read by both runtimes, so the field names must not drift.

use serde::{Deserialize, Serialize};

const MB: i64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PlanId {
	Free,
	Individual,
	Startup,
	Enterprise,
	Payg,
}

impl PlanId {
	pub const ALL: [PlanId; 5] = [
		PlanId::Free,
		PlanId::Individual,
		PlanId::Startup,
		PlanId::Enterprise,
		PlanId::Payg,
	];

	pub fn as_str(self) -> &'static str {
		match self {
			PlanId::Free => "free",
			PlanId::Individual => "individual",
			PlanId::Startup => "startup",
			PlanId::Enterprise => "enterprise",
			PlanId::Payg => "payg",
		}
	}

	/// `isPlanId` + narrowing: `None` for anything outside the catalog.
	pub fn parse(id: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|plan| plan.as_str() == id)
	}
}

/// `PlanLimits`. `daily_email_limit: None` means no daily cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanLimits {
	pub plan_id: PlanId,
	pub monthly_emails: i64,
	pub daily_email_limit: Option<i64>,
	pub overage_enabled: bool,
	pub max_agent_inboxes: i64,
	pub max_webhooks: i64,
	pub max_custom_domains: i64,
	pub max_attachment_bytes: i64,
	pub data_retention_days: i64,
	pub dedicated_ip_count: i64,
	pub max_smtp_providers: i64,
}

/// `getPlanLimits`: a copy of the catalog entry.
pub fn get_plan_limits(plan_id: PlanId) -> PlanLimits {
	let base = |monthly_emails, daily_email_limit, overage_enabled| PlanLimits {
		plan_id,
		monthly_emails,
		daily_email_limit,
		overage_enabled,
		max_agent_inboxes: 0,
		max_webhooks: 0,
		max_custom_domains: 0,
		max_attachment_bytes: 5 * MB,
		data_retention_days: 45,
		dedicated_ip_count: 0,
		max_smtp_providers: 0,
	};
	match plan_id {
		PlanId::Free => PlanLimits {
			max_agent_inboxes: 3,
			max_webhooks: 3,
			max_custom_domains: 3,
			max_attachment_bytes: MB,
			max_smtp_providers: 1,
			..base(6_000, Some(200), false)
		},
		PlanId::Individual => PlanLimits {
			max_agent_inboxes: 5,
			max_webhooks: 5,
			max_custom_domains: 5,
			max_smtp_providers: 2,
			..base(50_000, None, true)
		},
		PlanId::Startup => PlanLimits {
			max_agent_inboxes: 10,
			max_webhooks: 10,
			max_custom_domains: 10,
			dedicated_ip_count: 1,
			max_smtp_providers: 3,
			..base(100_000, None, true)
		},
		// Pay as you go: Free's monthly allowance plus Pro limits while
		// prepaid credits are valid.
		PlanId::Payg => PlanLimits {
			max_agent_inboxes: 5,
			max_webhooks: 5,
			max_custom_domains: 5,
			max_smtp_providers: 2,
			..base(6_000, None, false)
		},
		PlanId::Enterprise => PlanLimits {
			max_agent_inboxes: 10,
			max_webhooks: 10,
			max_custom_domains: 10,
			dedicated_ip_count: 1,
			max_smtp_providers: 5,
			..base(100_000, None, true)
		},
	}
}

/// A stored plan as read from the database, where rows written before a
/// field existed lack it. [`StoredPlanLimits::resolve`] fills those from the
/// plan's catalog entry.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPlanLimits {
	pub plan_id: Option<String>,
	pub monthly_emails: Option<i64>,
	#[serde(default, deserialize_with = "explicit_null")]
	pub daily_email_limit: Option<Option<i64>>,
	pub overage_enabled: Option<bool>,
	pub max_agent_inboxes: Option<i64>,
	pub max_webhooks: Option<i64>,
	pub max_custom_domains: Option<i64>,
	pub max_attachment_bytes: Option<i64>,
	pub data_retention_days: Option<i64>,
	pub dedicated_ip_count: Option<i64>,
	pub max_smtp_providers: Option<i64>,
}

/// Tells a present `null` (`Some(None)`, no cap) from a missing field (`None`).
fn explicit_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<i64>>, D::Error> {
	Option::<i64>::deserialize(d).map(Some)
}

impl StoredPlanLimits {
	/// `None` when the plan id is missing or not in the catalog.
	pub fn resolve(self) -> Option<PlanLimits> {
		let plan_id = PlanId::parse(self.plan_id.as_deref()?)?;
		let c = get_plan_limits(plan_id);
		Some(PlanLimits {
			plan_id,
			monthly_emails: self.monthly_emails.unwrap_or(c.monthly_emails),
			daily_email_limit: self.daily_email_limit.unwrap_or(c.daily_email_limit),
			overage_enabled: self.overage_enabled.unwrap_or(c.overage_enabled),
			max_agent_inboxes: self.max_agent_inboxes.unwrap_or(c.max_agent_inboxes),
			max_webhooks: self.max_webhooks.unwrap_or(c.max_webhooks),
			max_custom_domains: self.max_custom_domains.unwrap_or(c.max_custom_domains),
			max_attachment_bytes: self.max_attachment_bytes.unwrap_or(c.max_attachment_bytes),
			data_retention_days: self.data_retention_days.unwrap_or(c.data_retention_days),
			dedicated_ip_count: self.dedicated_ip_count.unwrap_or(c.dedicated_ip_count),
			max_smtp_providers: self.max_smtp_providers.unwrap_or(c.max_smtp_providers),
		})
	}
}

/// A numeric cap where `None` means unlimited, which is always the higher.
fn higher_cap(current: Option<i64>, next: Option<i64>) -> Option<i64> {
	match (current, next) {
		(Some(a), Some(b)) => Some(a.max(b)),
		_ => None,
	}
}

/// `applyPlanChange`: the organization's plan after moving to `next_plan_id`.
///
/// Catalog values replace matching fields. Fields the organization already
/// had customized (different from its old plan's catalog) stay, taking the
/// higher cap.
pub fn apply_plan_change(current: Option<&PlanLimits>, next_plan_id: PlanId) -> PlanLimits {
	let next = get_plan_limits(next_plan_id);
	let Some(current) = current else {
		return next;
	};
	let old = get_plan_limits(current.plan_id);
	let mut result = next.clone();

	macro_rules! keep_extra_number {
		($($field:ident),*) => {$(
			if current.$field != old.$field {
				result.$field = current.$field.max(next.$field);
			}
		)*};
	}
	keep_extra_number!(
		monthly_emails,
		max_agent_inboxes,
		max_webhooks,
		max_custom_domains,
		max_attachment_bytes,
		data_retention_days,
		dedicated_ip_count,
		max_smtp_providers
	);
	if current.daily_email_limit != old.daily_email_limit {
		result.daily_email_limit = higher_cap(current.daily_email_limit, next.daily_email_limit);
	}
	if current.overage_enabled != old.overage_enabled {
		result.overage_enabled = current.overage_enabled;
	}
	result
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn catalog_matches_typescript() {
		let free = serde_json::to_value(get_plan_limits(PlanId::Free)).unwrap();
		assert_eq!(
			free,
			json!({
				"planId": "free", "monthlyEmails": 6000, "dailyEmailLimit": 200,
				"overageEnabled": false, "maxAgentInboxes": 3, "maxWebhooks": 3,
				"maxCustomDomains": 3, "maxAttachmentBytes": 1048576,
				"dataRetentionDays": 45, "dedicatedIpCount": 0, "maxSmtpProviders": 1
			})
		);
		let startup = get_plan_limits(PlanId::Startup);
		assert_eq!(startup.monthly_emails, 100_000);
		assert_eq!(startup.daily_email_limit, None);
		assert_eq!(startup.dedicated_ip_count, 1);
		assert_eq!(get_plan_limits(PlanId::Enterprise).max_smtp_providers, 5);
		assert_eq!(get_plan_limits(PlanId::Payg).monthly_emails, 6_000);
		assert!(!get_plan_limits(PlanId::Payg).overage_enabled);
		assert_eq!(get_plan_limits(PlanId::Individual).monthly_emails, 50_000);
	}

	#[test]
	fn plan_ids_parse_like_is_plan_id() {
		for plan in PlanId::ALL {
			assert_eq!(PlanId::parse(plan.as_str()), Some(plan));
		}
		assert_eq!(PlanId::parse("pro"), None);
		assert_eq!(PlanId::parse("FREE"), None);
	}

	#[test]
	fn plan_change_without_current_is_the_catalog() {
		assert_eq!(
			apply_plan_change(None, PlanId::Startup),
			get_plan_limits(PlanId::Startup)
		);
	}

	#[test]
	fn plan_change_keeps_customizations_with_the_higher_cap() {
		let mut current = get_plan_limits(PlanId::Free);
		current.max_custom_domains = 50; // custom, above Startup's 10
		current.max_webhooks = 4; // custom, below Startup's 10
		current.daily_email_limit = Some(1_000); // custom; Startup has no cap
		let next = apply_plan_change(Some(&current), PlanId::Startup);
		assert_eq!(next.plan_id, PlanId::Startup);
		assert_eq!(next.max_custom_domains, 50);
		assert_eq!(next.max_webhooks, 10);
		assert_eq!(next.daily_email_limit, None);
		// Untouched fields follow the new catalog.
		assert_eq!(next.monthly_emails, 100_000);
		assert_eq!(next.max_attachment_bytes, 5 * MB);
	}

	#[test]
	fn plan_change_keeps_a_custom_overage_flag() {
		let mut current = get_plan_limits(PlanId::Individual);
		current.overage_enabled = false;
		let next = apply_plan_change(Some(&current), PlanId::Startup);
		assert!(!next.overage_enabled);
		let downgraded = apply_plan_change(Some(&get_plan_limits(PlanId::Startup)), PlanId::Free);
		assert_eq!(downgraded, get_plan_limits(PlanId::Free));
	}

	#[test]
	fn stored_plans_fill_missing_fields_from_the_catalog() {
		let stored: StoredPlanLimits = serde_json::from_value(json!({
			"planId": "individual", "monthlyEmails": 70000, "dailyEmailLimit": null
		}))
		.unwrap();
		let plan = stored.resolve().unwrap();
		assert_eq!(plan.monthly_emails, 70_000);
		assert_eq!(plan.daily_email_limit, None);
		assert_eq!(plan.max_smtp_providers, 2);

		let missing_daily: StoredPlanLimits =
			serde_json::from_value(json!({ "planId": "free" })).unwrap();
		assert_eq!(
			missing_daily.resolve().unwrap().daily_email_limit,
			Some(200)
		);

		let unknown: StoredPlanLimits =
			serde_json::from_value(json!({ "planId": "gold" })).unwrap();
		assert!(unknown.resolve().is_none());
	}
}
