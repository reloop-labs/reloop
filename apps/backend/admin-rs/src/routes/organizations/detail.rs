//! `GET /v1/organizations/{organizationId}`: the organization hub.

use axum::{
	Json,
	extract::{Path, State},
};
use chrono::{Duration, NaiveDateTime};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthAdmin,
	billing::{usable_prepaid_credits, utc_day_start},
};
use sqlx::PgPool;

use super::{
	billing, db,
	models::{
		DomainRow, OrganizationCounts, OrganizationCredits, OrganizationDetail, OrganizationDomain,
	},
};
use crate::{audit::now_millis, errors};

/// Get organization detail
///
/// Everything about one organization: members, domains with their new-domain
/// daily cap, API keys, templates, webhooks, mailboxes, recent emails,
/// support threads, credits, plan, email stats (today and the last 7 days)
/// and the last admin actions on it. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/organizations/{organizationId}",
	tag = "Admin",
	operation_id = "getApiAdminV1OrganizationsByOrganizationId",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = OrganizationDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_organization(
	AuthAdmin(_ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<OrganizationDetail>> {
	let org = db::find_organization(&pool, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(&organization_id))?;

	let now = now_millis();
	// UTC midnight (TS used the server's local midnight).
	let today = utc_day_start(now);
	let week = now - Duration::days(7);
	let id = organization_id.as_str();

	let (
		sending_block,
		members,
		domains,
		credits,
		plan,
		api_keys,
		templates,
		webhooks,
		mailboxes,
		recent_emails,
		support_conversations,
		recent_audit,
		resource_counts,
		email_stats,
	) = tokio::try_join!(
		db::active_sending_block(&pool, id, now),
		db::members(&pool, id),
		db::domains(&pool, id),
		db::credits(&pool, id),
		db::plan(&pool, id),
		db::api_keys(&pool, id),
		db::templates(&pool, id),
		db::webhooks(&pool, id),
		db::mailboxes(&pool, id),
		db::recent_emails(&pool, id),
		db::support_conversations(&pool, id),
		db::recent_audit(&pool, id),
		db::resource_counts(&pool, id),
		db::email_stats(&pool, id, today, week.min(today)),
	)
	.map_err(ApiError::internal)?;

	let domain_ids: Vec<String> = domains.iter().map(|d| d.id.clone()).collect();
	let sent_by_domain = db::sent_by_domain(&pool, &domain_ids, today)
		.await
		.map_err(ApiError::internal)?;

	let counts = OrganizationCounts {
		members: members.len() as i64,
		domains: domains.len() as i64,
		api_keys: resource_counts.api_keys,
		templates: resource_counts.templates,
		webhooks: resource_counts.webhooks,
		mailboxes: resource_counts.mailboxes,
		emails: resource_counts.emails,
		support_threads: support_conversations.len() as i64,
	};
	let domains = domains
		.into_iter()
		.map(|d| {
			let sent_today = sent_by_domain.get(&d.id).copied().unwrap_or(0);
			domain_with_cap(d, sent_today, now)
		})
		.collect();

	Ok(Json(OrganizationDetail {
		id: org.id,
		name: org.name,
		slug: org.slug,
		status: org.status,
		created_at: org.created_at,
		updated_at: org.updated_at,
		billing_email: org.billing_email,
		billing_name: org.billing_name,
		logo: org.logo,
		external_customer_id: org.external_customer_id,
		is_suspect: org.is_suspect,
		suspect_reason: org.suspect_reason,
		suspect_severity: org.suspect_severity,
		suspect_category: org.suspect_category,
		suspect_updated_at: org.suspect_updated_at,
		sending_block: sending_block.map(Into::into),
		counts,
		email_stats: email_stats.into(),
		credits: credits.map(|c| OrganizationCredits {
			prepaid_credits: usable_prepaid_credits(c.prepaid_credits, c.prepaid_expires_at, now),
			credits_used: c.credits_used,
			credits_remaining: c.credits_remaining,
			monthly_credits: c.monthly_credits,
			status: c.status,
			current_period_start: c.current_period_start,
			current_period_end: c.current_period_end,
			prepaid_expires_at: c.prepaid_expires_at,
		}),
		plan: plan.map(Into::into),
		members,
		domains,
		api_keys,
		templates,
		webhooks,
		mailboxes,
		recent_emails: recent_emails.into_iter().map(Into::into).collect(),
		support_conversations,
		recent_audit,
	}))
}

/// A domain with its warmup cap (`checkDomainAgeDailyCap`'s rules). The age
/// counts from the registrar date stored at domain creation, else from
/// when the domain was added to Reloop.
///
/// TS looked the registrar date up over RDAP, live, for every domain
/// without a stored one, on every page view (up to 4 s per registry). The
/// sender gate writes that date back on the first send, so this view reads
/// only what is stored and reports `source: "reloop"` until then.
pub fn domain_with_cap(d: DomainRow, sent_today: i64, now: NaiveDateTime) -> OrganizationDomain {
	let age_days = billing::domain_age_days(d.registered_at.unwrap_or(d.created_at), now);
	let age_cap = billing::domain_initial_daily_cap(age_days);
	let override_cap = d.daily_cap_override.map(i64::from);
	let daily_cap = billing::resolve_effective_daily_cap(age_cap, override_cap);
	let source = if override_cap.is_some() {
		"override"
	} else if d.registered_at.is_some() {
		"stored"
	} else {
		"reloop"
	};
	OrganizationDomain {
		id: d.id,
		domain: d.domain,
		status: d.status,
		system_verified: d.system_verified,
		created_at: d.created_at,
		daily_cap_override: d.daily_cap_override,
		sending_blocked_at: d.sending_blocked_at,
		sending_blocked_message: d.sending_blocked_message,
		sending_blocked_source: d.sending_blocked_source,
		registrar_created_at: d.registered_at,
		age_days,
		age_cap,
		daily_cap,
		sent_today,
		remaining: daily_cap.map(|cap| (cap - sent_today).max(0)),
		source: source.to_string(),
	}
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	fn domain(registered_at: Option<&str>, override_cap: Option<i32>) -> DomainRow {
		DomainRow {
			id: "dom_1".into(),
			domain: "example.com".into(),
			status: "active".into(),
			system_verified: true,
			created_at: at("2026-06-28T00:00:00Z"),
			registered_at: registered_at.map(at),
			daily_cap_override: override_cap,
			sending_blocked_at: None,
			sending_blocked_message: None,
			sending_blocked_source: None,
		}
	}

	#[test]
	fn caps_follow_the_stored_registrar_date() {
		let now = at("2026-06-30T12:00:00Z");
		// Added to Reloop 2 days ago, no registrar date: 50 a day.
		let fresh = domain_with_cap(domain(None, None), 30, now);
		assert_eq!((fresh.age_days, fresh.daily_cap), (2, Some(50)));
		assert_eq!(fresh.remaining, Some(20));
		assert_eq!(fresh.source, "reloop");
		assert_eq!(fresh.registrar_created_at, None);

		// Registered years ago: dynamic, no cap.
		let old = domain_with_cap(domain(Some("2020-01-01T00:00:00Z"), None), 30, now);
		assert_eq!(
			(old.age_cap, old.daily_cap, old.remaining),
			(None, None, None)
		);
		assert_eq!(old.source, "stored");

		// An override raises the band and wins the source.
		let raised = domain_with_cap(domain(None, Some(1_000)), 1_200, now);
		assert_eq!(raised.daily_cap, Some(1_000));
		assert_eq!(raised.remaining, Some(0));
		assert_eq!(raised.source, "override");
	}

	#[test]
	fn domains_serialize_like_the_ts_schema() {
		let now = at("2026-06-30T12:00:00Z");
		let value = serde_json::to_value(domain_with_cap(domain(None, None), 0, now)).unwrap();
		assert_eq!(value["createdAt"], "2026-06-28T00:00:00.000Z");
		assert_eq!(value["registrarCreatedAt"], serde_json::Value::Null);
		assert_eq!(value["ageCap"], 50);
		assert_eq!(value["dailyCapOverride"], serde_json::Value::Null);
		assert!(value.get("registeredAt").is_none());
	}
}
