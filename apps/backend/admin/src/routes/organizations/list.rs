//! `GET /v1/organizations`.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, billing};
use sqlx::PgPool;

use super::{
	db,
	models::{ListOrganizationsQuery, OrganizationItem, OrganizationsResponse},
};
use crate::{
	audit::now_millis,
	extract::{QueryParams, contains_pattern_untrimmed, default_page},
};

/// List all organizations
///
/// Organizations newest first with member and domain counts, credits and
/// plan. Filter by name/slug (`q`), `status`, `plan` and `isSuspect`.
/// Platform admin only (the session cookie of a `super-admin`).
#[utoipa::path(
	get,
	path = "/v1/organizations",
	tag = "Admin",
	operation_id = "getApiAdminV1Organizations",
	params(ListOrganizationsQuery),
	responses(
		(status = 200, body = OrganizationsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_organizations(
	AuthAdmin(_ctx): AuthAdmin,
	State(pool): State<PgPool>,
	QueryParams(query): QueryParams<ListOrganizationsQuery>,
) -> ApiResult<Json<OrganizationsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let filters = db::OrganizationFilters {
		pattern: query
			.q
			.as_deref()
			.filter(|q| !q.is_empty())
			.map(contains_pattern_untrimmed),
		status: query.status,
		plan: query.plan,
		is_suspect: query.is_suspect,
	};

	let (total, rows) = tokio::try_join!(
		db::count_organizations(&pool, &filters),
		db::list_organizations(&pool, &filters, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;

	let ids: Vec<String> = rows.iter().map(|o| o.id.clone()).collect();
	let (members, domains) = tokio::try_join!(
		db::member_counts(&pool, &ids),
		db::domain_counts(&pool, &ids),
	)
	.map_err(ApiError::internal)?;

	let now = now_millis();
	let items = rows
		.into_iter()
		.map(|o| OrganizationItem {
			member_count: members.get(&o.id).copied().unwrap_or(0),
			domain_count: domains.get(&o.id).copied().unwrap_or(0),
			prepaid_credits: o
				.prepaid_credits
				.map(|credits| billing::usable_prepaid_credits(credits, o.prepaid_expires_at, now)),
			id: o.id,
			name: o.name,
			slug: o.slug,
			status: o.status,
			created_at: o.created_at,
			billing_email: o.billing_email,
			credits_remaining: o.credits_remaining,
			plan_id: o.plan_id,
			is_suspect: o.is_suspect,
			suspect_reason: o.suspect_reason,
			suspect_severity: o.suspect_severity,
			suspect_category: o.suspect_category,
			suspect_updated_at: o.suspect_updated_at,
		})
		.collect();
	Ok(Json(OrganizationsResponse { items, total }))
}
