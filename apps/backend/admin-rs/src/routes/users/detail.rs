//! `GET /v1/users/{userId}`: the user hub.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, billing::usable_prepaid_credits};
use sqlx::PgPool;

use super::{
	db,
	models::{UserDetail, UserOrganization},
};
use crate::{audit::now_millis, errors};

/// Get platform user hub detail
///
/// One user with their organizations (credits, plan, domain count), API
/// keys and support threads. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/users/{userId}",
	tag = "Admin",
	operation_id = "getApiAdminV1UsersByUserId",
	params(("userId" = String, Path)),
	responses(
		(status = 200, body = UserDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_user(
	AuthAdmin(_ctx): AuthAdmin,
	State(pool): State<PgPool>,
	Path(user_id): Path<String>,
) -> ApiResult<Json<UserDetail>> {
	let user = db::find_user(&pool, &user_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::user_not_found(&user_id))?;

	let (memberships, support_conversations, api_keys) = tokio::try_join!(
		db::memberships(&pool, &user_id),
		db::support_conversations(&pool, &user_id),
		db::api_keys(&pool, &user_id),
	)
	.map_err(ApiError::internal)?;
	let org_ids: Vec<String> = memberships
		.iter()
		.map(|m| m.organization_id.clone())
		.collect();
	let domain_counts = db::domain_counts(&pool, &org_ids)
		.await
		.map_err(ApiError::internal)?;

	let now = now_millis();
	let organizations = memberships
		.into_iter()
		.map(|m| UserOrganization {
			domain_count: domain_counts.get(&m.organization_id).copied().unwrap_or(0),
			prepaid_credits: m
				.prepaid_credits
				.map(|credits| usable_prepaid_credits(credits, m.prepaid_expires_at, now)),
			member_id: m.member_id,
			role: m.role,
			joined_at: m.joined_at,
			id: m.organization_id,
			name: m.organization_name,
			slug: m.organization_slug,
			status: m.organization_status,
			billing_email: m.billing_email,
			credits_remaining: m.credits_remaining,
			credits_used: m.credits_used,
			monthly_credits: m.monthly_credits,
			prepaid_expires_at: m.prepaid_expires_at,
			plan_id: m.plan_id,
		})
		.collect();

	Ok(Json(UserDetail {
		id: user.id,
		name: user.name,
		email: user.email,
		image: user.image,
		role: user.role,
		banned: user.banned.unwrap_or(false),
		ban_reason: user.ban_reason,
		ban_expires: user.ban_expires,
		email_verified: user.email_verified,
		active_organization_id: user.active_organization_id,
		created_at: user.created_at,
		updated_at: user.updated_at,
		is_suspect: user.is_suspect,
		suspect_reason: user.suspect_reason,
		suspect_severity: user.suspect_severity,
		suspect_category: user.suspect_category,
		suspect_updated_at: user.suspect_updated_at,
		organizations,
		api_keys,
		support_conversations,
	}))
}
