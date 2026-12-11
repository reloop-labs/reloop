//! `POST /suppressions` (and `/v1/suppressions`): put an address on the
//! organization's suppression list with a reason.
//!
//! The address is matched and stored lowercased (mail's send-time check
//! looks it up that way). An existing contact, or its tombstone, is blocked
//! in place; otherwise a blocked contact is created. Manual suppressions
//! never carry `suppression_reason`: that field marks system suppressions,
//! which also apply to other organizations.

use axum::{Router, body::Bytes, extract::State, response::Response, routing::post};
use reloop_service::{
	ApiResult, audit::RequestInfo, auth::Auth, email_address::normalize, scope::js_trim,
};
use serde_json::Value;
use utoipa::OpenApi;

use crate::{
	routes::contact::{
		errors,
		models::{CONTACT_COLUMNS, ContactRow, SuppressionResponse},
		shared::{
			Audit, Audited, CONTACT, Call, Len, Problems, body_object, bus_events, iso, now,
			opt_email, publish, req_string,
		},
		validate::EMAIL_MAX_LENGTH,
	},
	state::AppState,
};

pub const AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "suppressed",
	success_status: 200,
};

const REASON_MAX_LENGTH: usize = 500;

/// `{email, reason}`: `reason` must hold a non-space character.
pub fn body(body: Option<&Value>) -> ApiResult<(String, String)> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let email = if map.contains_key("email") {
		opt_email(&mut problems, map, "email", Some(EMAIL_MAX_LENGTH))
	} else {
		problems.add("/email", "is required");
		None
	};
	let reason = req_string(&mut problems, map, "reason", Len::max(REASON_MAX_LENGTH));
	// TypeBox `pattern: "\\S"` (JavaScript white space).
	let reason = reason.filter(|r| {
		let ok = !js_trim(r).is_empty();
		if !ok {
			problems.add("/reason", "must contain a non-space character");
		}
		ok
	});
	problems.finish(
		"body",
		(email.unwrap_or_default(), reason.unwrap_or_default()),
	)
}

/// Add Suppression
///
/// Adds an email address to the organization's suppression list with a reason. Creates the contact if it does not exist. Sends to the address are rejected until it is removed.
#[utoipa::path(
	post,
	path = "/v1/suppressions",
	tag = "Contact",
	operation_id = "postApiContactsV1Suppressions",
	request_body(content = Object, description = "email and reason"),
	responses(
		(status = 200, body = SuppressionResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn add_suppression(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let json = call.json_body(&body)?;
		let (email, reason) = self::body(json.as_ref())?;
		call.require_full_access().await?;
		let organization_id = call.org();
		let (contact, created, note) =
			suppress(&state, organization_id, call.user_id(), &email, &reason).await?;
		let lifecycle = contact.lifecycle(organization_id);
		let first = if created {
			bus_events::CONTACT_CREATED
		} else {
			bus_events::CONTACT_UPDATED
		};
		publish(&state, first, &lifecycle).await;
		publish(&state, bus_events::CONTACT_BLOCKED, &lifecycle).await;
		Ok(Audited::new(SuppressionResponse {
			object: "suppression",
			contact_id: contact.id.clone(),
			email: contact.email.clone(),
			suppression_source: "manual",
			suppression_note: note,
			suppressed_at: iso(&contact.suppressed_at.unwrap_or_else(now)),
		}))
	}
	.await;
	call.respond_audited(AUDIT, result)
}

/// The suppressed contact, whether it was created (or restored from a
/// tombstone), and the stored note.
pub async fn suppress(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	raw_email: &str,
	reason: &str,
) -> ApiResult<(ContactRow, bool, String)> {
	let email = normalize(raw_email);
	let note = js_trim(reason).to_string();
	let mut tx = state.db.begin().await.map_err(errors::database)?;
	let rows: Vec<ContactRow> = sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact
		 WHERE email = $1 AND organization_id = $2 LIMIT 2 FOR UPDATE"
	))
	.bind(&email)
	.bind(organization_id)
	.fetch_all(&mut *tx)
	.await
	.map_err(errors::database)?;
	let active = rows.iter().find(|r| r.deleted_at.is_none());
	let tombstone = rows.iter().find(|r| r.deleted_at.is_some());
	if active.is_some_and(|a| a.status == "blocked" || a.suppression_reason.is_some()) {
		return Err(errors::already_suppressed());
	}

	let now = now();
	let (contact, created) = match active.or(tombstone) {
		Some(existing) => {
			let updated: ContactRow = sqlx::query_as(&format!(
				"UPDATE contact SET status = 'blocked', suppression_reason = NULL,
				   suppressed_at = $2, suppression_note = $3, updated_at = $2, deleted_at = NULL
				 WHERE id = $1 RETURNING {CONTACT_COLUMNS}"
			))
			.bind(&existing.id)
			.bind(now)
			.bind(&note)
			.fetch_one(&mut *tx)
			.await
			.map_err(errors::database)?;
			(updated, active.is_none())
		}
		None => {
			let inserted: ContactRow = sqlx::query_as(&format!(
				"INSERT INTO contact
				   (id, email, status, suppressed_at, suppression_note, organization_id, user_id,
				    created_at, updated_at)
				 VALUES ($1, $2, 'blocked', $3, $4, $5, $6, $3, $3)
				 RETURNING {CONTACT_COLUMNS}"
			))
			.bind(format!("con_{}", cuid2::create_id()))
			.bind(&email)
			.bind(now)
			.bind(&note)
			.bind(organization_id)
			.bind(user_id)
			.fetch_one(&mut *tx)
			.await
			.map_err(errors::database)?;
			(inserted, true)
		}
	};
	tx.commit().await.map_err(errors::database)?;
	Ok((contact, created, note))
}

/// Mounted at the service root and under `/v1`, like the contact routes.
pub fn router() -> Router<AppState> {
	Router::new().route("/suppressions", post(add_suppression))
}

#[derive(OpenApi)]
#[openapi(paths(add_suppression))]
struct SuppressionDoc;

pub fn openapi() -> utoipa::openapi::OpenApi {
	SuppressionDoc::openapi()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn reason_needs_a_non_space_character() {
		assert_eq!(
			body(Some(&json!({"email": "A@B.co", "reason": " x "}))).unwrap(),
			("A@B.co".to_string(), " x ".to_string())
		);
		for bad in [
			json!({"email": "a@b.co", "reason": "  "}),
			json!({"email": "a@b.co"}),
			json!({"email": "a@b.co", "reason": "r".repeat(501)}),
			json!({"reason": "r"}),
		] {
			assert_eq!(body(Some(&bad)).unwrap_err().status.as_u16(), 422, "{bad}");
		}
	}
}
