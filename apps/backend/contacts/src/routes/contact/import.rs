//! `POST /import`: create many contacts in one request, such as the rows of a
//! CSV file. One request per contact would run into the API rate limit.
//!
//! Every contact is handled like `POST /create`, in its own transaction, so a
//! bad one does not stop the others. If the address already exists, only a
//! more restrictive status is applied: an import can unsubscribe a contact but
//! never resubscribe one.

use axum::{body::Bytes, extract::State, response::Response};
use reloop_service::{
	ApiError, ApiResult, audit::RequestInfo, auth::Auth, email_address::normalize,
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use super::{
	consent::most_restrictive,
	create::{self, Created},
	errors,
	shared::{Audited, Call, bus_events, publish},
	update::{self, Updated},
	validate::{self, UpdateContact},
};
use crate::state::AppState;

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct ImportResponse {
	pub object: &'static str,
	pub created: usize,
	/// Existing contacts that got a more restrictive status.
	pub updated: usize,
	/// Existing contacts that were left as they are.
	pub skipped: usize,
	pub failed: usize,
	/// Why each failed contact failed.
	pub errors: Vec<ImportError>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImportError {
	/// Position in the request's `contacts`, from 0.
	pub index: usize,
	pub message: String,
}

/// Import Contacts
///
/// Creates up to 200 contacts in one request. An address that already exists is skipped, unless the import unsubscribes or blocks it. Contacts that fail are listed in `errors`; the others are still imported.
#[utoipa::path(
	post,
	path = "/v1/import",
	tag = "Contact",
	operation_id = "postApiContactsV1Import",
	request_body(content = Object, description = "contacts (required): 1 to 200 objects with the fields of Create Contact"),
	responses(
		(status = 200, body = ImportResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn import_contacts(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let contacts = validate::import_body(body.as_ref())?;
		call.require_full_access().await?;

		let mut response = ImportResponse {
			object: "contact_import",
			..ImportResponse::default()
		};
		for (index, contact) in contacts.iter().enumerate() {
			match import_one(&state, call.org(), call.user_id(), contact).await {
				Ok(Imported::Created(created)) => {
					response.created += 1;
					publish(&state, bus_events::CONTACT_CREATED, &created.lifecycle).await;
					call.audit_one(create::AUDIT, contact, Audited::new(created.response));
				}
				Ok(Imported::Updated(updated, status)) => {
					response.updated += 1;
					update::publish_update(&state, Some(status), &updated).await;
					call.audit_one(
						update::AUDIT,
						contact,
						Audited::with_changes(updated.response, updated.changes),
					);
				}
				Ok(Imported::Skipped) => response.skipped += 1,
				Err(error) => {
					response.failed += 1;
					response.errors.push(ImportError {
						index,
						message: message(&error),
					});
				}
			}
		}
		Ok(response)
	}
	.await;
	call.respond(result)
}

enum Imported {
	Created(Created),
	Updated(Updated, &'static str),
	Skipped,
}

async fn import_one(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	contact: &Value,
) -> ApiResult<Imported> {
	let input = validate::create_body(Some(contact))?;
	let email = normalize(&input.email);
	let status = input.status.unwrap_or("subscribed");
	match create::create(state, organization_id, user_id, input).await {
		Ok(created) => return Ok(Imported::Created(created)),
		Err(error) if error.status.as_u16() == 409 => {}
		Err(error) => return Err(error),
	}

	let existing: Option<(String, String)> = sqlx::query_as(
		"SELECT id, status::text FROM contact
		 WHERE email = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(&email)
	.bind(organization_id)
	.fetch_optional(&state.db)
	.await
	.map_err(errors::database)?;
	let Some((id, current)) = existing else {
		return Ok(Imported::Skipped);
	};
	if most_restrictive(&current, status) == current {
		return Ok(Imported::Skipped);
	}
	let change = UpdateContact {
		email: None,
		first_name: None,
		last_name: None,
		status: Some(status),
		properties: None,
	};
	let updated = update::update(state, organization_id, &id, change).await?;
	Ok(Imported::Updated(updated, status))
}

/// The first invalid field if there is one, else what went wrong.
fn message(error: &ApiError) -> String {
	match error.body.errors.as_deref() {
		Some([first, ..]) => format!("{} {}", first.path, first.message),
		_ => error.body.message.clone(),
	}
}
