//! `GET /v1/org-plans`.

use std::collections::HashMap;

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::AuthNoOrg};

use crate::models::credits::{OrgPlan, OrgPlansResponse};
use crate::{db::credits as db, errors, state::AppState};

/// List plans for the user's organizations
///
/// Returns the Reloop plan id for each organization the signed-in user belongs to.
#[utoipa::path(
	get,
	path = "/v1/org-plans",
	tag = "Credits",
	operation_id = "getApiCreditsV1Org-plans",
	responses(
		(status = 200, body = OrgPlansResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []), ("cookieAuth" = []))
)]
pub async fn list_org_plans(
	State(state): State<AppState>,
	AuthNoOrg(ctx): AuthNoOrg,
) -> ApiResult<Json<OrgPlansResponse>> {
	let organization_ids = db::member_organization_ids(&state.db, &ctx.user_id)
		.await
		.map_err(errors::database_error)?;
	if organization_ids.is_empty() {
		return Ok(Json(OrgPlansResponse { plans: Vec::new() }));
	}
	let rows = db::plan_ids_for(&state.db, &organization_ids)
		.await
		.map_err(errors::database_error)?;
	Ok(Json(OrgPlansResponse {
		plans: plans_for_memberships(&organization_ids, rows),
	}))
}

/// `plansForMemberships`: one entry per membership, `free` without a plan row.
pub fn plans_for_memberships(
	organization_ids: &[String],
	rows: Vec<(String, String)>,
) -> Vec<OrgPlan> {
	let by_org: HashMap<String, String> = rows.into_iter().collect();
	organization_ids
		.iter()
		.map(|organization_id| OrgPlan {
			organization_id: organization_id.clone(),
			plan_id: by_org
				.get(organization_id)
				.cloned()
				.unwrap_or_else(|| "free".to_string()),
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `list-org-plans.test.ts`.
	#[test]
	fn defaults_missing_plan_rows_to_free() {
		assert_eq!(
			plans_for_memberships(
				&["org_1".to_string(), "org_2".to_string()],
				vec![("org_2".to_string(), "startup".to_string())],
			),
			vec![
				OrgPlan {
					organization_id: "org_1".into(),
					plan_id: "free".into()
				},
				OrgPlan {
					organization_id: "org_2".into(),
					plan_id: "startup".into()
				},
			]
		);
	}
}
