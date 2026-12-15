//! `GET /v1/users`.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use sqlx::PgPool;

use super::{
	db::{self, UserFilters, UserSort},
	models::{AdminUserItem, AdminUsersResponse, ListUsersQuery, SortDirection},
};
use crate::extract::{QueryParams, contains_pattern, default_page};

/// The filters `listUsersController` applies: `isSuspect` wins over
/// `status`; `role=all` is no filter.
pub fn user_filters(query: &ListUsersQuery) -> UserFilters {
	let (is_suspect, banned) = match (query.is_suspect, query.status.as_deref()) {
		(Some(is_suspect), _) => (Some(is_suspect), None),
		(None, Some("suspect")) => (Some(true), None),
		(None, Some("banned")) => (None, Some(true)),
		(None, Some("active")) => (None, Some(false)),
		_ => (None, None),
	};
	UserFilters {
		is_suspect,
		banned,
		role: query
			.role
			.clone()
			.filter(|role| !role.is_empty() && role != "all"),
		pattern: query
			.q
			.as_deref()
			.filter(|q| !q.trim().is_empty())
			.map(contains_pattern),
		name_only: query.search_field.as_deref() == Some("name"),
	}
}

/// List platform users with suspect status
///
/// Users with their suspect flags, organization count and active
/// organization. Search by email/name (`q`, `searchField`), filter by
/// `role`, `status` or `isSuspect`, sort by `email`, `name` or `createdAt`.
/// Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/users",
	tag = "Admin",
	operation_id = "getApiAdminV1Users",
	params(ListUsersQuery),
	responses(
		(status = 200, body = AdminUsersResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_users(
	AuthAdmin(_ctx): AuthAdmin,
	State(pool): State<PgPool>,
	QueryParams(query): QueryParams<ListUsersQuery>,
) -> ApiResult<Json<AdminUsersResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let filters = user_filters(&query);
	let sort = UserSort::parse(query.sort_by.as_deref());
	let ascending = query.sort_direction.unwrap_or_default() == SortDirection::Asc;

	let (total, rows) = tokio::try_join!(
		db::count_users(&pool, &filters),
		db::list_users(&pool, &filters, sort, ascending, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;

	let user_ids: Vec<String> = rows.iter().map(|u| u.id.clone()).collect();
	let mut org_ids: Vec<String> = rows
		.iter()
		.filter_map(|u| u.active_organization_id.clone())
		.filter(|id| !id.is_empty())
		.collect();
	org_ids.sort_unstable();
	org_ids.dedup();
	let (memberships, org_names) = tokio::try_join!(
		db::membership_counts(&pool, &user_ids),
		db::organization_names(&pool, &org_ids),
	)
	.map_err(ApiError::internal)?;

	let items = rows
		.into_iter()
		.map(|u| AdminUserItem {
			organization_count: memberships.get(&u.id).copied().unwrap_or(0),
			active_org_name: u
				.active_organization_id
				.as_ref()
				.and_then(|id| org_names.get(id).cloned()),
			id: u.id,
			name: u.name,
			email: u.email,
			image: u.image,
			role: u.role,
			banned: u.banned.unwrap_or(false),
			ban_reason: u.ban_reason,
			email_verified: u.email_verified,
			created_at: u.created_at,
			updated_at: u.updated_at,
			is_suspect: u.is_suspect,
			suspect_reason: u.suspect_reason,
			suspect_severity: u.suspect_severity,
			suspect_category: u.suspect_category,
			suspect_updated_at: u.suspect_updated_at,
		})
		.collect();
	Ok(Json(AdminUsersResponse { items, total }))
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_query;

	fn filters(query: &str) -> UserFilters {
		user_filters(&parse_query::<ListUsersQuery>(query).unwrap())
	}

	#[test]
	fn status_and_suspect_filters() {
		let f = filters("status=banned");
		assert_eq!((f.is_suspect, f.banned), (None, Some(true)));
		let f = filters("status=active");
		assert_eq!((f.is_suspect, f.banned), (None, Some(false)));
		let f = filters("status=suspect");
		assert_eq!((f.is_suspect, f.banned), (Some(true), None));
		// isSuspect wins over status.
		let f = filters("isSuspect=false&status=banned");
		assert_eq!((f.is_suspect, f.banned), (Some(false), None));
		let f = filters("status=whatever&role=all");
		assert_eq!((f.is_suspect, f.banned, f.role), (None, None, None));
		assert_eq!(
			filters("role=super-admin").role.as_deref(),
			Some("super-admin")
		);
	}

	#[test]
	fn search_is_escaped_and_sorted_safely() {
		let f = filters("q=%2050%25_off%20&searchField=name");
		assert_eq!(f.pattern.as_deref(), Some("%50\\%\\_off%"));
		assert!(f.name_only);
		assert!(filters("q=%20%20").pattern.is_none());
		assert!(!filters("q=a&searchField=email").name_only);
		assert_eq!(UserSort::parse(Some("email")), UserSort::Email);
		assert_eq!(UserSort::parse(Some("id; DROP TABLE")), UserSort::CreatedAt);
		assert!(parse_query::<ListUsersQuery>("sortDirection=up").is_err());
		assert!(parse_query::<ListUsersQuery>("isSuspect=maybe").is_err());
	}
}
