//! spam routes, ported from `apps/backend/admin/src/routes/admin/`
//! `spam/spam.route.ts`, `spam/spam.controllers.ts`, with the scoring in
//! `crate::spam_risk` (`lib/spam-risk.ts`), the per-domain signals in
//! [`domain_risk`] (`@reloop/db/domain-risk`) and the outbound check in
//! [`spam_check`] (`@reloop/db/spam-check`).

mod db;
pub mod domain_risk;
mod models;
mod psl;
mod report;
pub mod spam_check;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::{get, post},
};
use chrono::Duration;
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, error::ApiFieldError};
use serde_json::json;
use utoipa::OpenApi;

use self::{
	models::{
		ListQuery, SpamBlockBody, SpamBlockResponse, SpamRiskListResponse, SpamRiskReport,
		SpamUnblockBody, SpamUnblockResponse,
	},
	spam_check::{SpamCheckBody, SpamCheckResult},
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::{JsonBody, QueryParams, js_len, page},
	spam_risk::RiskLevel,
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_spam_organizations,
	get_spam_report,
	block_organization,
	unblock_organization,
	check_spam
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/spam/organizations", get(list_spam_organizations))
		.route(
			"/v1/spam/organizations/{organizationId}",
			get(get_spam_report),
		)
		.route(
			"/v1/spam/organizations/{organizationId}/block",
			post(block_organization),
		)
		.route(
			"/v1/spam/organizations/{organizationId}/unblock",
			post(unblock_organization),
		)
		.route("/v1/spam/check", post(check_spam))
}

/// `t.String({ minLength: 1, maxLength: 500 })` on `reason`.
fn validate_reason(reason: &str) -> ApiResult<()> {
	let len = js_len(reason);
	if (1..=500).contains(&len) {
		return Ok(());
	}
	Err(ApiError::validation(
		"request body",
		vec![ApiFieldError {
			path: "/reason".into(),
			message: "must be between 1 and 500 characters".into(),
		}],
	))
}

async fn find_org_or_404(state: &AppState, organization_id: &str) -> ApiResult<db::OrgRow> {
	db::find_org(&state.db, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::organization_not_found(organization_id))
}

async fn report_for(state: &AppState, org: db::OrgRow) -> ApiResult<SpamRiskReport> {
	report::build_reports(&state.db, vec![org], now_millis())
		.await
		.map_err(ApiError::internal)?
		.pop()
		.ok_or_else(|| ApiError::internal("risk facts missing for loaded org"))
}

/// How many organizations the spam-risk list would show at `high` or above.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HighRiskSummary {
	pub high_or_critical: i64,
	pub scanned: i64,
}

/// The overview's high-risk count: the same candidates and scoring as
/// [`list_spam_organizations`] (at most [`db::MAX_CANDIDATES`] busiest
/// senders plus as many newest organizations, active only), counted at
/// level `high` or above. Database reads and pure scoring only.
pub async fn high_risk_summary(
	pool: &sqlx::PgPool,
	now: chrono::NaiveDateTime,
) -> sqlx::Result<HighRiskSummary> {
	let candidates = db::candidate_ids(pool, now - Duration::days(7)).await?;
	if candidates.is_empty() {
		return Ok(HighRiskSummary::default());
	}
	let orgs = db::active_orgs(pool, &candidates).await?;
	let scanned = orgs.len() as i64;
	let high_or_critical = report::build_reports(pool, orgs, now)
		.await?
		.iter()
		.filter(|r| r.level >= RiskLevel::High)
		.count() as i64;
	Ok(HighRiskSummary {
		high_or_critical,
		scanned,
	})
}

/// The spam-risk score and level of each organization in `ids` (any
/// status), for the abuse queue. Database reads and pure scoring only.
pub async fn risk_by_organization(
	pool: &sqlx::PgPool,
	ids: &[String],
	now: chrono::NaiveDateTime,
) -> sqlx::Result<std::collections::HashMap<String, (i64, RiskLevel)>> {
	if ids.is_empty() {
		return Ok(Default::default());
	}
	let orgs = db::orgs_by_ids(pool, ids).await?;
	Ok(report::build_reports(pool, orgs, now)
		.await?
		.into_iter()
		.map(|r| (r.organization_id, (r.score, r.level)))
		.collect())
}

/// Riskiest active organizations by spam-risk score
///
/// Scores active organizations that sent mail or were created in the last
/// 7 days (dormant orgs cannot be spamming; at most 500 of each) and lists
/// those at or above `minLevel` (default `medium`), highest score first.
/// Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/spam/organizations",
	tag = "Admin",
	operation_id = "getApiAdminV1SpamOrganizations",
	params(ListQuery),
	responses(
		(status = 200, body = SpamRiskListResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_spam_organizations(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<SpamRiskListResponse>> {
	let limit = page(query.limit, None, 50, 200)?.limit as usize;
	let min_level = query.min_level.unwrap_or(RiskLevel::Medium);
	let now = now_millis();

	let candidates = db::candidate_ids(&state.db, now - Duration::days(7))
		.await
		.map_err(ApiError::internal)?;
	if candidates.is_empty() {
		return Ok(Json(SpamRiskListResponse {
			items: Vec::new(),
			total: 0,
			scanned: 0,
		}));
	}
	let orgs = db::active_orgs(&state.db, &candidates)
		.await
		.map_err(ApiError::internal)?;
	let scanned = orgs.len();
	let mut items: Vec<SpamRiskReport> = report::build_reports(&state.db, orgs, now)
		.await
		.map_err(ApiError::internal)?
		.into_iter()
		.filter(|r| r.level >= min_level)
		.collect();
	items.sort_by_key(|r| std::cmp::Reverse(r.score));
	let total = items.len();
	items.truncate(limit);
	Ok(Json(SpamRiskListResponse {
		items,
		total,
		scanned,
	}))
}

/// Spam-risk report for one organization
///
/// The organization's spam-risk score, level, the signals behind it, its
/// 7-day send stats and each live domain's own signals. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/spam/organizations/{organizationId}",
	tag = "Admin",
	operation_id = "getApiAdminV1SpamOrganizationsByOrganizationId",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = SpamRiskReport),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_spam_report(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<SpamRiskReport>> {
	let org = find_org_or_404(&state, &organization_id).await?;
	Ok(Json(report_for(&state, org).await?))
}

/// Suspend an organization for spam (stops API + SMTP sending)
///
/// Suspends the organization (every send path checks it), flags it as a
/// spam suspect at its current risk level (at least `medium`) and, with
/// `banUsers`, bans and flags its members. Platform admins and the acting
/// admin are never banned. The change and its audit entry commit together.
#[utoipa::path(
	post,
	path = "/v1/spam/organizations/{organizationId}/block",
	tag = "Admin",
	operation_id = "postApiAdminV1SpamOrganizationsByOrganizationIdBlock",
	params(("organizationId" = String, Path)),
	request_body = SpamBlockBody,
	responses(
		(status = 200, body = SpamBlockResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn block_organization(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<SpamBlockBody>,
) -> ApiResult<Json<SpamBlockResponse>> {
	validate_reason(&body.reason)?;
	let org = find_org_or_404(&state, &organization_id).await?;
	let org_name = org.name.clone();
	let risk = report_for(&state, org).await?;
	let severity = if risk.level == RiskLevel::Low {
		RiskLevel::Medium
	} else {
		risk.level
	};
	let now = now_millis();

	let user_ids = if body.ban_users == Some(true) {
		db::bannable_member_ids(&state.db, &organization_id, &ctx.user_id)
			.await
			.map_err(ApiError::internal)?
	} else {
		Vec::new()
	};

	// The block and its audit row commit together, or not at all.
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let Some(previous_status) = db::lock_org_status(&mut tx, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::organization_not_found(&organization_id));
	};
	db::suspend_org_for_spam(
		&mut tx,
		&organization_id,
		&body.reason,
		severity.as_str(),
		now,
	)
	.await
	.map_err(ApiError::internal)?;
	if !user_ids.is_empty() {
		db::ban_users_for_spam(
			&mut tx,
			&user_ids,
			&body.reason,
			&format!("Spam block on organization {org_name}: {}", body.reason),
			severity.as_str(),
			now,
		)
		.await
		.map_err(ApiError::internal)?;
	}
	AdminAuditEntry::new(&ctx.user_id, "organization.spam.blocked", "organization")
		.resource(&organization_id)
		.organization(&organization_id)
		.metadata(json!({
			"reason": body.reason,
			"previousStatus": previous_status,
			"riskScore": risk.score,
			"riskLevel": risk.level,
			"signals": risk.signals.iter().map(|s| &s.id).collect::<Vec<_>>(),
			"bannedUserIds": user_ids,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	Ok(Json(SpamBlockResponse {
		success: true,
		status: "suspended",
		risk_score: risk.score,
		risk_level: risk.level,
		banned_user_count: user_ids.len(),
	}))
}

/// Reactivate an organization and release reputation pauses
///
/// Reactivates the organization, clears its suspect flag and releases any
/// active reputation pause. Member bans are lifted only with `unbanUsers`
/// (a user may have been banned for something else). The change and its
/// audit entry commit together.
#[utoipa::path(
	post,
	path = "/v1/spam/organizations/{organizationId}/unblock",
	tag = "Admin",
	operation_id = "postApiAdminV1SpamOrganizationsByOrganizationIdUnblock",
	params(("organizationId" = String, Path)),
	request_body = SpamUnblockBody,
	responses(
		(status = 200, body = SpamUnblockResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn unblock_organization(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(organization_id): Path<String>,
	JsonBody(body): JsonBody<SpamUnblockBody>,
) -> ApiResult<Json<SpamUnblockResponse>> {
	validate_reason(&body.reason)?;
	find_org_or_404(&state, &organization_id).await?;
	let now = now_millis();

	let user_ids = if body.unban_users == Some(true) {
		db::member_ids(&state.db, &organization_id)
			.await
			.map_err(ApiError::internal)?
	} else {
		Vec::new()
	};

	// The unblock and its audit row commit together, or not at all.
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let Some(previous_status) = db::lock_org_status(&mut tx, &organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::organization_not_found(&organization_id));
	};
	// Ends an abuse restriction too: its columns, its open events.
	let ended = crate::routes::abuse::service::end_restriction(
		&mut tx,
		&organization_id,
		&ctx.user_id,
		Some(&body.reason),
		crate::routes::abuse::service::now_utc(),
	)
	.await
	.map_err(ApiError::internal)?;
	db::reactivate_org(&mut tx, &organization_id, now)
		.await
		.map_err(ApiError::internal)?;
	let released = db::release_sending_blocks(&mut tx, &organization_id, now)
		.await
		.map_err(ApiError::internal)?;
	if !user_ids.is_empty() {
		db::unban_users(&mut tx, &user_ids, now)
			.await
			.map_err(ApiError::internal)?;
	}
	AdminAuditEntry::new(&ctx.user_id, "organization.spam.unblocked", "organization")
		.resource(&organization_id)
		.organization(&organization_id)
		.metadata(json!({
			"reason": body.reason,
			"previousStatus": previous_status,
			"releasedSendingBlocks": released,
			"unbannedUserIds": user_ids,
			"dismissedAbuseEvents": ended.dismissed_events,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	if ended.was_restricted {
		crate::routes::abuse::service::publish_unrestricted(
			&state.bus,
			&organization_id,
			crate::routes::abuse::service::now_utc(),
		)
		.await;
	}

	Ok(Json(SpamUnblockResponse {
		success: true,
		status: "active",
		released_sending_blocks: released,
		unbanned_user_count: user_ids.len(),
	}))
}

/// Score a message with the outbound spam check (no send)
///
/// Runs the verdict every send path uses (internal pattern scorer plus an
/// Rspamd scan) on the given message without sending it. Rspamd outages
/// fail open: `rspamd` is then `null` and only the internal scorer counts.
#[utoipa::path(
	post,
	path = "/v1/spam/check",
	tag = "Admin",
	operation_id = "postApiAdminV1SpamCheck",
	request_body = SpamCheckBody,
	responses(
		(status = 200, body = SpamCheckResult),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn check_spam(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	JsonBody(body): JsonBody<SpamCheckBody>,
) -> ApiResult<Json<SpamCheckResult>> {
	Ok(Json(
		spam_check::check_outbound_spam(&state.http, &body).await,
	))
}

#[cfg(test)]
mod tests;
