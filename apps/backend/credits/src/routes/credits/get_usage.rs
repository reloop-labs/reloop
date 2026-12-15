//! `GET /v1/usage`.

use axum::{Json, extract::State};
use reloop_service::{
	ApiResult,
	auth::Auth,
	billing::{
		SELF_HOSTED_MAX_ATTACHMENT_BYTES, is_self_hosted, iso, now_millis, plan_display_name,
		utc_day_start,
	},
	org_plan::OrgBillingRow,
	pricing::get_plan_limits,
};

use super::plan_view::usage_plan;
use crate::models::credits::{
	DailyUsage, GrantedPlan, PlanConversion, Prepaid, ResourceUsage, Resources, UsageCounts,
	UsageResponse, UsageSubscription,
};
use crate::{
	db::credits as db, errors, org_billing::get_or_provision_org_billing_tx, state::AppState,
};

/// Get usage summary
///
/// Returns full usage snapshot for the authenticated user's active organization
#[utoipa::path(
	get,
	path = "/v1/usage",
	tag = "Credits",
	operation_id = "getApiCreditsV1Usage",
	responses(
		(status = 200, body = UsageResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []), ("cookieAuth" = []))
)]
pub async fn get_usage(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<UsageResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let billing = get_or_provision_org_billing_tx(&state.db, organization_id)
		.await
		.map_err(|e| errors::database_error(format!("{e:#}")))?;
	let now = now_millis();
	let (counts, conversion) = tokio::try_join!(
		db::usage_counts(
			&state.db,
			organization_id,
			billing.credits.current_period_start,
			// Midnight UTC; the TS used the server's local midnight.
			utc_day_start(now),
		),
		db::latest_plan_conversion(&state.db, organization_id),
	)
	.map_err(errors::database_error)?;
	Ok(Json(usage_response(
		&billing,
		&counts,
		conversion.as_ref(),
		is_self_hosted(),
		now,
	)))
}

/// The response, from the rows read (pure, for tests).
pub fn usage_response(
	billing: &OrgBillingRow,
	counts: &UsageCounts,
	conversion: Option<&PlanConversion>,
	self_hosted: bool,
	now: chrono::NaiveDateTime,
) -> UsageResponse {
	let plan = &billing.plan;
	let credits = &billing.credits;
	let subscription = &billing.subscription;

	// A plan a Reloop admin granted (convert-plan) that is still the active
	// plan and is not backed by a Polar subscription.
	let granted_plan = conversion
		.filter(|c| {
			c.to_plan.as_deref() == Some(plan.plan_id.as_str())
				&& subscription.polar_subscription_id.is_none()
		})
		.map(|c| GrantedPlan {
			plan_id: plan.plan_id.as_str().to_string(),
			name: plan_display_name(plan.plan_id).to_string(),
			granted_at: iso(c.created_at),
		});

	let max_attachment_bytes = if self_hosted {
		SELF_HOSTED_MAX_ATTACHMENT_BYTES
	} else {
		plan.max_attachment_bytes.into()
	};
	let usage_plan = usage_plan(billing, max_attachment_bytes);
	let capped = |limit: i64| (!self_hosted).then_some(limit);
	// Same cap the SMTP service enforces: rows created before the column
	// existed hold 0, so fall back to the catalog value.
	let smtp_limit =
		i64::from(plan.max_smtp_providers).max(get_plan_limits(plan.plan_id).max_smtp_providers);

	UsageResponse {
		self_hosted,
		subscription: UsageSubscription {
			status: subscription.status.clone(),
			plan_id: subscription.plan_id.as_str().to_string(),
			cancel_at_period_end: subscription.cancel_at_period_end,
			credits_used: credits.credits_used.into(),
			credits_remaining: credits.credits_remaining.into(),
			credits_sent: counts.credits_sent,
			credits_received: counts.credits_received,
			current_period_start: iso(credits.current_period_start),
			current_period_end: iso(credits.current_period_end),
		},
		prepaid: Prepaid {
			balance: credits.usable_prepaid(now).into(),
			expires_at: credits.prepaid_expires_at.map(iso),
		},
		granted_plan,
		resources: Resources {
			agent_inboxes: ResourceUsage {
				used: counts.agent_inboxes,
				limit: capped(usage_plan.entitlements.max_agent_inboxes),
			},
			webhooks: ResourceUsage {
				used: counts.webhooks,
				limit: capped(usage_plan.entitlements.max_webhooks),
			},
			custom_domains: ResourceUsage {
				used: counts.custom_domains,
				limit: capped(usage_plan.entitlements.max_custom_domains),
			},
			smtp_providers: ResourceUsage {
				used: counts.smtp_providers,
				limit: capped(smtp_limit),
			},
			// Unlimited on every plan; counted so the page can show usage.
			contacts: ResourceUsage {
				used: counts.contacts,
				limit: None,
			},
			team_members: ResourceUsage {
				used: counts.team_members,
				limit: None,
			},
		},
		daily: DailyUsage {
			sent: counts.daily_sent,
			limit: if self_hosted {
				None
			} else {
				usage_plan.entitlements.daily_email_limit
			},
		},
		plan: usage_plan,
	}
}

#[cfg(test)]
mod tests {
	use chrono::{DateTime, NaiveDateTime};
	use reloop_service::{
		org_plan::{OrgCreditsRow, OrgPlanRow, OrgSubscriptionRow},
		pricing::PlanId,
	};

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	pub fn billing(plan_id: PlanId) -> OrgBillingRow {
		let t = at("2026-12-01T00:00:00Z");
		let end = at("2027-01-01T00:00:00Z");
		OrgBillingRow {
			plan: OrgPlanRow {
				id: "opl_1".into(),
				organization_id: "org_1".into(),
				plan_id,
				monthly_emails: 6_000,
				daily_email_limit: Some(200),
				overage_enabled: false,
				max_agent_inboxes: 3,
				max_webhooks: 3,
				max_custom_domains: 3,
				max_attachment_bytes: 1024 * 1024,
				data_retention_days: 45,
				dedicated_ip_count: 0,
				max_smtp_providers: 0,
				created_at: t,
				updated_at: t,
			},
			subscription: OrgSubscriptionRow {
				id: "osb_1".into(),
				organization_id: "org_1".into(),
				plan_id,
				status: "active".into(),
				polar_subscription_id: None,
				polar_customer_id: None,
				billing_cycle: "monthly".into(),
				current_period_start: t,
				current_period_end: end,
				cancel_at_period_end: false,
				canceled_at: None,
				past_due_since: None,
				created_at: t,
				updated_at: t,
			},
			credits: OrgCreditsRow {
				id: "ocr_1".into(),
				organization_id: "org_1".into(),
				credits_used: 100,
				credits_remaining: 5_900,
				monthly_credits: 6_000,
				daily_emails_used: 3,
				prepaid_credits: 4_000,
				prepaid_expires_at: Some(at("2027-03-01T00:00:00Z")),
				daily_window_start: t,
				current_period_start: t,
				current_period_end: end,
				status: "active".into(),
				created_at: t,
				updated_at: t,
			},
		}
	}

	fn counts() -> UsageCounts {
		UsageCounts {
			credits_sent: 90,
			credits_received: 10,
			agent_inboxes: 2,
			webhooks: 1,
			custom_domains: 1,
			daily_sent: 3,
			smtp_providers: 0,
			contacts: 1200,
			team_members: 4,
		}
	}

	#[test]
	fn hosted_usage_matches_the_typescript_shape() {
		let b = billing(PlanId::Free);
		let now = at("2026-12-15T00:00:00Z");
		let r = usage_response(&b, &counts(), None, false, now);
		let json = serde_json::to_value(&r).unwrap();
		assert_eq!(json["selfHosted"], false);
		assert_eq!(json["plan"]["id"], "free");
		assert_eq!(json["plan"]["name"], "Free");
		assert_eq!(json["plan"]["basePriceUsd"], "0.00");
		assert_eq!(json["plan"]["ratePerMinute"], 200);
		assert_eq!(json["plan"]["maxAttachmentSizeMb"], 1);
		assert_eq!(json["plan"]["overageLimit"], 0);
		assert_eq!(json["subscription"]["creditsSent"], 90);
		assert_eq!(
			json["subscription"]["currentPeriodEnd"],
			"2027-01-01T00:00:00.000Z"
		);
		assert_eq!(json["prepaid"]["balance"], 4_000);
		assert_eq!(json["prepaid"]["expiresAt"], "2027-03-01T00:00:00.000Z");
		assert_eq!(json["grantedPlan"], serde_json::Value::Null);
		assert_eq!(json["resources"]["agentInboxes"]["limit"], 3);
		// Stored 0 falls back to the catalog's SMTP cap.
		assert_eq!(json["resources"]["smtpProviders"]["limit"], 1);
		assert_eq!(
			json["resources"]["contacts"]["limit"],
			serde_json::Value::Null
		);
		assert_eq!(
			json["daily"],
			serde_json::json!({ "sent": 3, "limit": 200 })
		);
	}

	#[test]
	fn self_hosted_has_no_limits_and_the_attachment_cap() {
		let r = usage_response(
			&billing(PlanId::Free),
			&counts(),
			None,
			true,
			at("2026-12-15T00:00:00Z"),
		);
		assert!(r.self_hosted);
		assert_eq!(r.plan.max_attachment_size_mb, 10);
		assert_eq!(
			r.plan.entitlements.max_attachment_bytes,
			SELF_HOSTED_MAX_ATTACHMENT_BYTES
		);
		assert_eq!(r.resources.webhooks.limit, None);
		assert_eq!(r.resources.smtp_providers.limit, None);
		assert_eq!(r.daily.limit, None);
	}

	#[test]
	fn expired_prepaid_shows_zero() {
		let r = usage_response(
			&billing(PlanId::Payg),
			&counts(),
			None,
			false,
			at("2027-04-01T00:00:00Z"),
		);
		assert_eq!(r.prepaid.balance, 0);
		assert_eq!(r.plan.name, "Pay as you go");
	}

	#[test]
	fn granted_plan_only_for_the_active_unpaid_plan() {
		let mut b = billing(PlanId::Startup);
		let conversion = PlanConversion {
			to_plan: Some("startup".into()),
			created_at: at("2026-11-02T10:00:00Z"),
		};
		let now = at("2026-12-15T00:00:00Z");
		let r = usage_response(&b, &counts(), Some(&conversion), false, now);
		let granted = r.granted_plan.unwrap();
		assert_eq!(granted.name, "Growth");
		assert_eq!(granted.granted_at, "2026-11-02T10:00:00.000Z");

		let other = PlanConversion {
			to_plan: Some("individual".into()),
			..conversion.clone()
		};
		assert!(
			usage_response(&b, &counts(), Some(&other), false, now)
				.granted_plan
				.is_none()
		);

		b.subscription.polar_subscription_id = Some("sub_1".into());
		assert!(
			usage_response(&b, &counts(), Some(&conversion), false, now)
				.granted_plan
				.is_none()
		);
	}
}
