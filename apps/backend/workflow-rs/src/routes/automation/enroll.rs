//! `POST /v1/automations/{automation_id}/enroll`: start an active automation
//! for one contact (by id, or by email, creating the contact if needed).

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::ApiResult;

use super::require_automation;
use crate::{
	access::FullAccess,
	audit::RequestInfo,
	contact::{self, ContactInput, Resolved},
	db,
	engine::{self, AutomationRef, EnrollError, EnrollOutcome, SkipReason},
	errors,
	models::{EnrollBody, EnrollResponse, EnrollmentResponse},
	routes::{Call, internal},
	state::AppState,
	validate,
};

/// Enroll a contact
///
/// Starts this active automation for a contact. Pass contactId or email (email creates the contact if needed).
#[utoipa::path(
	post,
	path = "/v1/automations/{automation_id}/enroll",
	tag = "Automations",
	operation_id = "postApiWorkflowV1AutomationsByAutomation_idEnroll",
	params(("automation_id" = String, Path, description = "Automation ID (auto_...)")),
	request_body = EnrollBody,
	responses(
		(status = 200, body = EnrollResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn enroll_contact(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	Path(automation_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &access, request);
	let result = async {
		validate::path_id("automation_id", &automation_id)?;
		let body = call.json_body(&body)?;
		let input = validate::enroll(body.as_ref())?;
		enroll(&state, &access, &automation_id, input).await
	}
	.await;
	call.respond(result)
}

async fn enroll(
	state: &AppState,
	access: &FullAccess,
	id: &str,
	body: EnrollBody,
) -> ApiResult<EnrollResponse> {
	let organization_id = access.organization_id();
	let automation = require_automation(state, id, organization_id).await?;
	if automation.status != "active" {
		return Err(errors::not_active());
	}

	let resolved = contact::resolve_or_create(
		state,
		ContactInput {
			organization_id,
			user_id: &access.0.user_id,
			contact_id: body.contact_id.as_deref(),
			email: body.email.as_deref(),
			first_name: body.first_name.as_deref(),
			last_name: body.last_name.as_deref(),
		},
	)
	.await
	.map_err(internal)?;
	let (contact, created) = match resolved {
		Resolved::Found { contact, created } => (contact, created),
		Resolved::Required => return Err(errors::automation_contact_required()),
		Resolved::NotFound => return Err(errors::automation_contact_not_found()),
	};
	if contact.status == "unsubscribed" || contact.status == "blocked" {
		return Err(errors::contact_not_sendable(&contact.status));
	}
	if contact.suppression_reason.is_some() {
		return Err(errors::contact_not_sendable("suppressed"));
	}

	let outcome = engine::enroll(
		state,
		AutomationRef {
			id: &automation.id,
			organization_id,
			active_version_id: automation.active_version_id.as_deref(),
			reentry: &automation.reentry,
		},
		&contact.id,
		None,
	)
	.await;
	let (enrollment_id, delay_ms) = match outcome {
		Ok(EnrollOutcome::Enrolled {
			enrollment_id,
			delay_ms,
			..
		}) => (enrollment_id, delay_ms),
		Ok(EnrollOutcome::Skipped {
			reason,
			existing_enrollment_id,
		}) => {
			return Err(match reason {
				SkipReason::AlreadyEnrolled => {
					errors::already_enrolled(existing_enrollment_id.as_deref().unwrap_or("unknown"))
				}
				SkipReason::NoSteps | SkipReason::MissingNode => errors::cannot_enroll(
					"This automation has no sendable steps after the trigger.",
				),
				SkipReason::MissingVersion => errors::cannot_enroll(
					"This automation has no published version to enroll against.",
				),
			});
		}
		Err(EnrollError::InvalidDelay(why)) => {
			return Err(errors::cannot_enroll(format!(
				"The first step can't be scheduled: {why}"
			)));
		}
		Err(EnrollError::Db(error)) => return Err(internal(error)),
	};

	let enrollment = db::find_enrollment(&state.db, &enrollment_id, id, organization_id)
		.await
		.map_err(internal)?
		.ok_or_else(|| errors::enrollment_not_found(&enrollment_id))?;
	Ok(EnrollResponse {
		enrollment: EnrollmentResponse::new(&enrollment),
		contact_created: created,
		delay_ms,
	})
}
