//! `PATCH /v1/billing/admin/organizations/{organizationId}/plan`: a
//! platform admin edits one organization's limits, port of
//! `routes/billing/admin/patch-plan`.
//!
//! Differences from the TS, all fixes:
//! - Limits must be whole numbers in `0..=2147483647` (422); the TS took
//!   any number, so `1.5` or `1e12` failed in the database with a 500.
//!   Whole floats (`5000.0`, `1e3`) are accepted, as `t.Number()` did.
//! - An unknown organization is a 404; the TS hit a foreign key (500).
//! - Raising or lowering `monthlyEmails` moves this period's
//!   `credits_remaining` by the change (never below zero), so manual
//!   top-ups survive; the TS only set `monthly_credits`, and since sends
//!   spend `credits_remaining`, the grant did nothing until the next
//!   period.
//! - Plan, credits and limits change in one transaction with the credits
//!   row locked.

use axum::{
	Json,
	body::Bytes,
	extract::{Path, State},
};
use reloop_service::{
	ApiResult,
	auth::AuthAdmin,
	billing::now_millis,
	org_plan::{OrgPlanRow, apply_limits_to_org_plan, limits_from_row},
	pricing::PlanLimits,
};

use crate::{
	db::billing as db,
	errors,
	models::billing::{AdminPlanPatchBody, AdminPlanPatchResponse},
	org_billing::lock_org_billing,
	state::AppState,
	validate,
};

/// Edit an organization's lifetime plan
///
/// Grant extra inboxes, webhooks, or included emails for one organization. Changes persist until edited again.
#[utoipa::path(
	patch,
	path = "/v1/billing/admin/organizations/{organizationId}/plan",
	tag = "Billing",
	operation_id = "patchApiCreditsV1BillingAdminOrganizationsByOrganizationIdPlan",
	params(("organizationId" = String, Path, description = "Organization ID")),
	request_body = crate::models::billing::AdminPlanPatchBody,
	responses(
		(status = 200, body = AdminPlanPatchResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("cookieAuth" = []))
)]
pub async fn patch_org_plan(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	Path(organization_id): Path<String>,
	body: Bytes,
) -> ApiResult<Json<AdminPlanPatchResponse>> {
	let body: AdminPlanPatchBody = validate::json_body(&body)?;
	let patch = validate_patch(&body)?;

	let saved = save_patch(&state.db, &organization_id, &patch).await?;

	tracing::info!(
		organization_id = %organization_id,
		plan_id = saved.plan_id.as_str(),
		"Admin updated organization plan limits"
	);
	Ok(Json(AdminPlanPatchResponse {
		organization_id,
		plan_id: saved.plan_id.as_str().to_string(),
		monthly_emails: saved.monthly_emails.into(),
		daily_email_limit: saved.daily_email_limit.map(i64::from),
		overage_enabled: saved.overage_enabled,
		max_agent_inboxes: saved.max_agent_inboxes.into(),
		max_webhooks: saved.max_webhooks.into(),
		max_custom_domains: saved.max_custom_domains.into(),
		max_attachment_bytes: saved.max_attachment_bytes.into(),
		data_retention_days: saved.data_retention_days.into(),
		dedicated_ip_count: saved.dedicated_ip_count.into(),
		max_smtp_providers: saved.max_smtp_providers.into(),
	}))
}

/// Applies the patch in one transaction with the credits row locked.
async fn save_patch(
	db: &sqlx::PgPool,
	organization_id: &str,
	patch: &PlanPatch,
) -> ApiResult<OrgPlanRow> {
	let mut tx = db.begin().await.map_err(errors::database_error)?;
	if !crate::db::organization_exists(&mut tx, organization_id)
		.await
		.map_err(errors::database_error)?
	{
		return Err(errors::credits_not_found(organization_id));
	}
	let billing = lock_org_billing(&mut tx, organization_id)
		.await
		.map_err(errors::database_error)?;
	let next = apply_patch(limits_from_row(&billing.plan), patch);
	let saved = apply_limits_to_org_plan(&mut tx, organization_id, &next)
		.await
		.map_err(errors::database_error)?;
	if patch.monthly_emails.is_some() {
		// Move the balance by the change in allowance (keeps top-ups).
		let delta = i64::from(saved.monthly_emails) - i64::from(billing.credits.monthly_credits);
		db::resize_current_period(
			&mut tx,
			&billing.credits.id,
			saved.monthly_emails,
			delta,
			now_millis(),
		)
		.await
		.map_err(errors::database_error)?;
	}
	tx.commit().await.map_err(errors::database_error)?;
	Ok(saved)
}

/// The patch with every limit checked: an integer (whole floats accepted)
/// that fits the `integer` column and is not negative.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct PlanPatch {
	monthly_emails: Option<i64>,
	daily_email_limit: Option<Option<i64>>,
	overage_enabled: Option<bool>,
	max_agent_inboxes: Option<i64>,
	max_webhooks: Option<i64>,
	max_custom_domains: Option<i64>,
	max_attachment_bytes: Option<i64>,
	data_retention_days: Option<i64>,
	dedicated_ip_count: Option<i64>,
	max_smtp_providers: Option<i64>,
}

fn limit(name: &str, value: Option<&serde_json::Number>) -> ApiResult<Option<i64>> {
	let Some(value) = value else {
		return Ok(None);
	};
	match validate::integer(value) {
		Some(n) if (0..=i64::from(i32::MAX)).contains(&n) => Ok(Some(n)),
		_ => Err(validate::field_error(
			&format!("/{name}"),
			"Expected an integer between 0 and 2147483647",
		)),
	}
}

fn validate_patch(body: &AdminPlanPatchBody) -> ApiResult<PlanPatch> {
	Ok(PlanPatch {
		monthly_emails: limit("monthlyEmails", body.monthly_emails.as_ref())?,
		daily_email_limit: match &body.daily_email_limit {
			None => None,
			Some(value) => Some(limit("dailyEmailLimit", value.as_ref())?),
		},
		overage_enabled: body.overage_enabled,
		max_agent_inboxes: limit("maxAgentInboxes", body.max_agent_inboxes.as_ref())?,
		max_webhooks: limit("maxWebhooks", body.max_webhooks.as_ref())?,
		max_custom_domains: limit("maxCustomDomains", body.max_custom_domains.as_ref())?,
		max_attachment_bytes: limit("maxAttachmentBytes", body.max_attachment_bytes.as_ref())?,
		data_retention_days: limit("dataRetentionDays", body.data_retention_days.as_ref())?,
		dedicated_ip_count: limit("dedicatedIpCount", body.dedicated_ip_count.as_ref())?,
		max_smtp_providers: limit("maxSmtpProviders", body.max_smtp_providers.as_ref())?,
	})
}

/// The current limits with the patch applied: a missing field keeps its
/// value, `dailyEmailLimit: null` removes the daily cap.
fn apply_patch(current: PlanLimits, patch: &PlanPatch) -> PlanLimits {
	PlanLimits {
		plan_id: current.plan_id,
		monthly_emails: patch.monthly_emails.unwrap_or(current.monthly_emails),
		daily_email_limit: patch.daily_email_limit.unwrap_or(current.daily_email_limit),
		overage_enabled: patch.overage_enabled.unwrap_or(current.overage_enabled),
		max_agent_inboxes: patch.max_agent_inboxes.unwrap_or(current.max_agent_inboxes),
		max_webhooks: patch.max_webhooks.unwrap_or(current.max_webhooks),
		max_custom_domains: patch
			.max_custom_domains
			.unwrap_or(current.max_custom_domains),
		max_attachment_bytes: patch
			.max_attachment_bytes
			.unwrap_or(current.max_attachment_bytes),
		data_retention_days: patch
			.data_retention_days
			.unwrap_or(current.data_retention_days),
		dedicated_ip_count: patch
			.dedicated_ip_count
			.unwrap_or(current.dedicated_ip_count),
		max_smtp_providers: patch
			.max_smtp_providers
			.unwrap_or(current.max_smtp_providers),
	}
}

#[cfg(test)]
mod tests {
	use reloop_service::pricing::{PlanId, get_plan_limits};

	use super::*;

	fn raw(json: &str) -> AdminPlanPatchBody {
		validate::json_body(json.as_bytes()).unwrap()
	}

	fn body(json: &str) -> PlanPatch {
		validate_patch(&raw(json)).unwrap()
	}

	#[test]
	fn missing_fields_keep_their_value_and_null_removes_the_cap() {
		let free = get_plan_limits(PlanId::Free);
		let next = apply_patch(free.clone(), &body(r#"{"maxWebhooks":9}"#));
		assert_eq!(next.max_webhooks, 9);
		assert_eq!(next.daily_email_limit, free.daily_email_limit);
		assert_eq!(next.plan_id, PlanId::Free);
		let next = apply_patch(free.clone(), &body(r#"{"dailyEmailLimit":null}"#));
		assert_eq!(next.daily_email_limit, None);
		let next = apply_patch(
			free,
			&body(r#"{"dailyEmailLimit":500,"overageEnabled":true}"#),
		);
		assert_eq!(next.daily_email_limit, Some(500));
		assert!(next.overage_enabled);
	}

	#[test]
	fn limits_must_fit_the_column() {
		assert!(validate_patch(&raw(r#"{"monthlyEmails":2147483647}"#)).is_ok());
		for (bad, path) in [
			(r#"{"monthlyEmails":-1}"#, "/monthlyEmails"),
			(r#"{"maxWebhooks":2147483648}"#, "/maxWebhooks"),
			(r#"{"dailyEmailLimit":-5}"#, "/dailyEmailLimit"),
			(r#"{"maxWebhooks":1.5}"#, "/maxWebhooks"),
			(r#"{"monthlyEmails":1e12}"#, "/monthlyEmails"),
		] {
			let e = validate_patch(&raw(bad)).unwrap_err();
			assert_eq!(e.status.as_u16(), 422, "{bad}");
			assert_eq!(e.body.errors.unwrap()[0].path, path);
		}
		// Not a number at all: rejected while parsing.
		let e = validate::json_body::<AdminPlanPatchBody>(br#"{"maxWebhooks":"9"}"#).unwrap_err();
		assert_eq!(e.status.as_u16(), 422);
		assert_eq!(e.body.errors.unwrap()[0].path, "/maxWebhooks");
	}

	#[test]
	fn whole_floats_are_integers() {
		let patch = body(r#"{"monthlyEmails":10000.0,"maxWebhooks":1e1,"dailyEmailLimit":5.0}"#);
		assert_eq!(patch.monthly_emails, Some(10_000));
		assert_eq!(patch.max_webhooks, Some(10));
		assert_eq!(patch.daily_email_limit, Some(Some(5)));
	}

	/// A manual top-up given earlier in the period survives a change of
	/// `monthlyEmails` (the balance moves by the change, it is not
	/// recomputed from usage).
	#[tokio::test]
	async fn raising_monthly_emails_keeps_a_top_up() {
		let Some(db) = crate::test_support::local_db().await else {
			return;
		};
		let org = format!("org_test_patch_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at, updated_at) VALUES ($1, $1, $1, now(), now())",
		)
		.bind(&org)
		.execute(&db)
		.await
		.unwrap();
		let result = async {
			crate::org_billing::get_or_provision_org_billing_tx(&db, &org)
				.await
				.unwrap();
			// Free: 6,000 monthly, then a 20,000 top-up and 1,000 sent.
			sqlx::query(
				"UPDATE organization_credits SET credits_remaining = 25000, credits_used = 1000 \
				 WHERE organization_id = $1",
			)
			.bind(&org)
			.execute(&db)
			.await
			.unwrap();
			save_patch(&db, &org, &body(r#"{"monthlyEmails":10000}"#))
				.await
				.unwrap();
			let (monthly, remaining): (i32, i32) = sqlx::query_as(
				"SELECT monthly_credits, credits_remaining FROM organization_credits WHERE organization_id = $1",
			)
			.bind(&org)
			.fetch_one(&db)
			.await
			.unwrap();
			assert_eq!((monthly, remaining), (10_000, 29_000));

			// Lowering never goes below zero.
			save_patch(&db, &org, &body(r#"{"monthlyEmails":0}"#))
				.await
				.unwrap();
			let remaining: i32 = sqlx::query_scalar(
				"SELECT credits_remaining FROM organization_credits WHERE organization_id = $1",
			)
			.bind(&org)
			.fetch_one(&db)
			.await
			.unwrap();
			assert_eq!(remaining, 19_000);
		};
		let outcome =
			futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(result)).await;
		let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
			.bind(&org)
			.execute(&db)
			.await;
		if let Err(panic) = outcome {
			std::panic::resume_unwind(panic);
		}
	}
}
