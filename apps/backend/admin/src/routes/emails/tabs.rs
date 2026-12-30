//! `GET /v1/emails/tabs`, `PUT` and `DELETE /v1/emails/tabs/{organizationId}`:
//! the organizations the console shows in their own tab on the Emails page
//! (and leaves out of "All emails"), shared by every platform admin.

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgExecutor;

use super::{
	LIST_MAX_EXCLUDED_ORGS, db, errors,
	models::{EmailTab, EmailTabsResponse},
};
use crate::{audit::AdminAuditEntry, state::AppState};

/// One tab per excluded organization, so the cap is the list's.
const MAX_EMAIL_TABS: i64 = LIST_MAX_EXCLUDED_ORGS as i64;

async fn tabs_response(db: impl PgExecutor<'_>) -> ApiResult<Json<EmailTabsResponse>> {
	let items = db::list_email_tabs(db)
		.await
		.map_err(ApiError::internal)?
		.into_iter()
		.map(|row| EmailTab {
			organization_id: row.organization_id,
			organization_name: row.organization_name,
			created_at: row.created_at,
		})
		.collect();
	Ok(Json(EmailTabsResponse { items }))
}

/// List the Emails page's organization tabs
///
/// Organizations shown in their own tab on the console's Emails page, oldest
/// first. The console leaves them out of "All emails". Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/emails/tabs",
	tag = "Admin",
	operation_id = "getApiAdminV1EmailsTabs",
	responses(
		(status = 200, body = EmailTabsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_email_tabs(
	AuthAdmin(_ctx): AuthAdmin,
	State(state): State<AppState>,
) -> ApiResult<Json<EmailTabsResponse>> {
	tabs_response(&state.db).await
}

/// Give an organization its own Emails tab
///
/// Adds the organization's tab for every admin; adding one that exists
/// changes nothing. At most 20 tabs. The tab and its `email_tab.added`
/// audit row commit together. Returns every tab. Platform admin only.
#[utoipa::path(
	put,
	path = "/v1/emails/tabs/{organizationId}",
	tag = "Admin",
	operation_id = "putApiAdminV1EmailsTabsByOrganizationId",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = EmailTabsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn add_email_tab(
	AuthAdmin(ctx): AuthAdmin,
	State(state): State<AppState>,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<EmailTabsResponse>> {
	add_tab(&state, &ctx.user_id, &organization_id).await
}

async fn add_tab(
	state: &AppState,
	actor_user_id: &str,
	organization_id: &str,
) -> ApiResult<Json<EmailTabsResponse>> {
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	// Serializes concurrent adds so the cap holds; reads still go through.
	sqlx::query("LOCK TABLE admin_email_tab IN SHARE ROW EXCLUSIVE MODE")
		.execute(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	if !db::organization_exists(&mut *tx, organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(crate::errors::organization_not_found(organization_id));
	}
	let count = db::count_email_tabs(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	let inserted = count < MAX_EMAIL_TABS
		&& db::insert_email_tab(&mut *tx, organization_id, actor_user_id)
			.await
			.map_err(ApiError::internal)?;
	if inserted {
		AdminAuditEntry::new(actor_user_id, "email_tab.added", "organization")
			.resource(organization_id)
			.organization(organization_id)
			.write(&mut *tx)
			.await
			.map_err(ApiError::internal)?;
	} else if count >= MAX_EMAIL_TABS {
		// Full, unless this organization already has its tab.
		let existing = db::list_email_tabs(&mut *tx)
			.await
			.map_err(ApiError::internal)?;
		if !existing
			.iter()
			.any(|t| t.organization_id == organization_id)
		{
			return Err(errors::too_many_email_tabs(MAX_EMAIL_TABS));
		}
	}
	let response = tabs_response(&mut *tx).await?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(response)
}

/// Move an organization back to All emails
///
/// Removes the organization's tab for every admin; removing one that does
/// not exist changes nothing. The removal and its `email_tab.removed` audit
/// row commit together. Returns every tab. Platform admin only.
#[utoipa::path(
	delete,
	path = "/v1/emails/tabs/{organizationId}",
	tag = "Admin",
	operation_id = "deleteApiAdminV1EmailsTabsByOrganizationId",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = EmailTabsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn remove_email_tab(
	AuthAdmin(ctx): AuthAdmin,
	State(state): State<AppState>,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<EmailTabsResponse>> {
	remove_tab(&state, &ctx.user_id, &organization_id).await
}

async fn remove_tab(
	state: &AppState,
	actor_user_id: &str,
	organization_id: &str,
) -> ApiResult<Json<EmailTabsResponse>> {
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	if db::delete_email_tab(&mut *tx, organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		AdminAuditEntry::new(actor_user_id, "email_tab.removed", "organization")
			.resource(organization_id)
			.organization(organization_id)
			.write(&mut *tx)
			.await
			.map_err(ApiError::internal)?;
	}
	let response = tabs_response(&mut *tx).await?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(response)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Opt-in: `ADMIN_DB_TESTS=1 cargo test -p be-admin`.
	#[tokio::test]
	async fn tabs_are_shared_audited_and_capped() {
		crate::test_db::with_db(|fx| async move {
			let state = &fx.state;
			let db = &state.db;
			let admin = fx.new_user("tab_admin", "super-admin").await;
			let org = fx.new_org("tab").await;
			let has_tab = |tabs: &EmailTabsResponse, id: &str| {
				tabs.items.iter().any(|t| t.organization_id == id)
			};

			let Json(tabs) = add_tab(state, &admin, &org).await.unwrap();
			assert!(has_tab(&tabs, &org));
			// Adding again is a no-op and writes no second audit row.
			let Json(tabs) = add_tab(state, &admin, &org).await.unwrap();
			assert!(has_tab(&tabs, &org));
			let Json(tabs) = remove_tab(state, &admin, &org).await.unwrap();
			assert!(!has_tab(&tabs, &org));
			let Json(tabs) = remove_tab(state, &admin, &org).await.unwrap();
			assert!(!has_tab(&tabs, &org));

			let audit: Vec<String> = sqlx::query_scalar(
				"SELECT action FROM admin_audit_log WHERE resource_type = 'organization' \
				 AND resource_id = $1 AND action LIKE 'email_tab.%' ORDER BY created_at",
			)
			.bind(&org)
			.fetch_all(db)
			.await
			.unwrap();
			assert_eq!(audit, ["email_tab.added", "email_tab.removed"]);

			let missing = format!("{}_missing", fx.tag);
			assert_eq!(
				add_tab(state, &admin, &missing).await.unwrap_err().status,
				404
			);
			// A failed audit insert (no user row) rolls the tab back.
			assert!(add_tab(state, &fx.ghost().0.user_id, &org).await.is_err());
			let Json(tabs) = tabs_response(db).await.unwrap();
			assert!(!has_tab(&tabs, &org));
		})
		.await;
	}
}
