//! `GET /v1/automations/{automation_id}/enrollments`: newest first, by page
//! or by cursor (keyset on `enrolled_at`, which never changes).

use axum::{
	extract::{Path, Query, State, rejection::QueryRejection},
	response::Response,
};
use reloop_service::{
	ApiResult,
	pagination::{decode_cursor, encode_cursor},
};

use super::require_automation_exists;
use crate::{
	access::FullAccess,
	audit::RequestInfo,
	db::{self, EnrollmentFilter},
	models::{EnrollmentListResponse, EnrollmentResponse},
	routes::{Call, internal, query},
	state::AppState,
	validate::{self, EnrollmentListParams, EnrollmentListQuery},
};

/// List enrollments
///
/// Lists contacts enrolled in this automation
#[utoipa::path(
	get,
	path = "/v1/automations/{automation_id}/enrollments",
	tag = "Automations",
	operation_id = "getApiWorkflowV1AutomationsByAutomation_idEnrollments",
	params(
		("automation_id" = String, Path, description = "Automation ID (auto_...)"),
		crate::models::EnrollmentListQueryDoc,
	),
	responses(
		(status = 200, body = EnrollmentListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_enrollments(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
	params: Result<Query<EnrollmentListParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = async {
		// Schema errors (422) come before the lookup (404), as in Elysia.
		let query = validate::enrollment_list_query(&query(params)?)?;
		require_automation_exists(&state, &automation_id, access.organization_id()).await?;
		list(&state, access.organization_id(), &automation_id, query).await
	}
	.await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	organization_id: &str,
	automation_id: &str,
	query: EnrollmentListQuery,
) -> ApiResult<EnrollmentListResponse> {
	// With a cursor, pagination is keyset-based and `page` is ignored.
	let position = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		query.page.offset()
	};
	let filter = EnrollmentFilter {
		organization_id,
		automation_id,
		status: query.status.as_deref(),
		since: query.since,
	};
	let limit = query.page.limit;
	let (mut rows, total) = tokio::try_join!(
		db::list_enrollments(&state.db, &filter, position.as_ref(), limit + 1, offset),
		db::count_enrollments(&state.db, &filter),
	)
	.map_err(internal)?;
	let has_more = rows.len() as i64 > limit;
	rows.truncate(limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more => Some(encode_cursor(last.enrolled_at, &last.id)),
		_ => None,
	};
	Ok(EnrollmentListResponse {
		enrollments: rows.iter().map(EnrollmentResponse::new).collect(),
		total,
		page: query.page.page,
		limit,
		has_more,
		next_cursor,
	})
}
