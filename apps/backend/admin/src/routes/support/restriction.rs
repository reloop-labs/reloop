//! `GET /v1/support/restriction`: whether the signed-in member's active
//! organization may send, for the dashboard's restriction banner and
//! `/dashboard/restricted`. Uses `AuthSupport` (session, organization
//! optional) because the usual guards refuse members of a suspended
//! organization.

use axum::{Json, extract::State};
use chrono::{DateTime, Utc};
use reloop_service::{ApiError, ApiResult, auth::support::AuthSupport};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
	routes::abuse::{MemberRestriction, restriction_for_member, rules},
	state::AppState,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestrictionResponse {
	pub restricted: bool,
	/// What to show the customer; `null` when not restricted.
	pub message: Option<String>,
	/// When the restriction started (ISO 8601); `null` when not restricted
	/// or unknown (a suspension without a restriction).
	#[serde(serialize_with = "crate::models::ts_utc_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub since: Option<DateTime<Utc>>,
}

impl RestrictionResponse {
	const NONE: Self = Self {
		restricted: false,
		message: None,
		since: None,
	};
}

/// What a member sees: a restriction's own message, or the generic
/// suspension text for a suspended organization without one.
pub fn view(row: Option<MemberRestriction>) -> RestrictionResponse {
	let Some(row) = row else {
		return RestrictionResponse::NONE;
	};
	if row.restricted_at.is_none() && row.status != "suspended" {
		return RestrictionResponse::NONE;
	}
	let message = row
		.restricted_at
		.and(row.restriction_message)
		.map(|m| m.trim().to_string())
		.filter(|m| !m.is_empty())
		.unwrap_or_else(|| {
			if row.restricted_at.is_some() {
				rules::DEFAULT_CUSTOMER_MESSAGE
			} else {
				rules::SUSPENDED_CUSTOMER_MESSAGE
			}
			.to_string()
		});
	RestrictionResponse {
		restricted: true,
		message: Some(message),
		since: row.restricted_at,
	}
}

/// Get the active organization's sending restriction
///
/// Whether sending is paused for the session's active organization (an
/// abuse restriction or a suspension), with the message to show and when
/// it started. Works for members of a suspended organization. Without an
/// active organization, or for a non-member, `restricted` is `false`.
/// Session cookie (`AuthSupport`).
#[utoipa::path(
	get,
	path = "/v1/support/restriction",
	tag = "Support",
	operation_id = "getApiAdminV1SupportRestriction",
	responses(
		(status = 200, body = RestrictionResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_restriction(
	AuthSupport(auth): AuthSupport,
	State(state): State<AppState>,
) -> ApiResult<Json<RestrictionResponse>> {
	let Some(organization_id) = auth.ctx.organization_id.as_deref() else {
		return Ok(Json(RestrictionResponse::NONE));
	};
	let row = restriction_for_member(&state.db, organization_id, &auth.ctx.user_id)
		.await
		.map_err(ApiError::internal)?;
	Ok(Json(view(row)))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn row(status: &str, at: Option<DateTime<Utc>>, message: Option<&str>) -> MemberRestriction {
		MemberRestriction {
			status: status.into(),
			restricted_at: at,
			restriction_message: message.map(str::to_string),
		}
	}

	#[test]
	fn active_or_unknown_organizations_are_not_restricted() {
		assert_eq!(view(None), RestrictionResponse::NONE);
		assert_eq!(
			view(Some(row("active", None, None))),
			RestrictionResponse::NONE
		);
		// A message left behind without a restriction is not shown.
		assert_eq!(
			view(Some(row("active", None, Some("stale")))),
			RestrictionResponse::NONE
		);
	}

	#[test]
	fn restrictions_show_their_message() {
		let at = Utc::now();
		let view = view(Some(row("suspended", Some(at), Some(" Paused. "))));
		assert!(view.restricted);
		assert_eq!(view.message.as_deref(), Some("Paused."));
		assert_eq!(view.since, Some(at));
	}

	#[test]
	fn restrictions_without_a_message_use_the_default() {
		let view = view(Some(row("suspended", Some(Utc::now()), Some("  "))));
		assert_eq!(
			view.message.as_deref(),
			Some(rules::DEFAULT_CUSTOMER_MESSAGE)
		);
	}

	#[test]
	fn plain_suspensions_use_the_generic_message() {
		let view = view(Some(row("suspended", None, None)));
		assert!(view.restricted);
		assert_eq!(
			view.message.as_deref(),
			Some(rules::SUSPENDED_CUSTOMER_MESSAGE)
		);
		assert_eq!(view.since, None);
	}
}
