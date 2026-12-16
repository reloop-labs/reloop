//! `PATCH /{contact_id}`: update a contact's fields, status and properties.
//!
//! `properties` replaces the whole set. Setting `status` to `subscribed`
//! clears a suppression and, when the contact was blocked or system
//! suppressed, records the org's `unsuppressedAt` override that mail reads.

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use chrono::NaiveDateTime;
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth, email_address::normalize};
use sqlx::{Postgres, QueryBuilder};

use super::{
	errors,
	field_changes::{self, FieldChange, Patch, Snapshot},
	models::{CONTACT_COLUMNS, ContactResponse, ContactRow},
	properties,
	shared::{
		Audit, Audited, CONTACT, Call, LifecyclePayload, bus_events, now, publish, webhook_events,
	},
	validate::{self, UpdateContact},
};
use crate::state::AppState;

pub const AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "updated",
	success_status: 200,
};

/// Update Contact
///
/// Updates an existing contact's information
#[utoipa::path(
	patch,
	path = "/v1/{contact_id}",
	tag = "Contact",
	operation_id = "patchApiContactsV1ByContact_id",
	params(("contact_id" = String, Path, description = "Unique contact identifier")),
	request_body(content = Object, description = "email, firstName, lastName, status, properties"),
	responses(
		(status = 200, body = ContactResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_contact(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(contact_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::update_body(body.as_ref())?;
		call.require_full_access().await?;
		let requested_status = input.status;
		let updated = update(&state, call.org(), &contact_id, input).await?;
		publish_update(&state, requested_status, &updated).await;
		Ok(Audited::with_changes(updated.response, updated.changes))
	}
	.await;
	call.respond_audited(AUDIT, result)
}

/// `contact.updated`, and the event of a new status if the request set one.
pub async fn publish_update(
	state: &AppState,
	requested_status: Option<&'static str>,
	updated: &Updated,
) {
	publish(state, bus_events::CONTACT_UPDATED, &updated.lifecycle).await;
	if let Some(status) = requested_status
		&& status != updated.previous_status
	{
		let subject = match status {
			"subscribed" => bus_events::CONTACT_SUBSCRIBED,
			"unsubscribed" => bus_events::CONTACT_UNSUBSCRIBED,
			_ => bus_events::CONTACT_BLOCKED,
		};
		publish(state, subject, &updated.lifecycle).await;
	}
}

/// The column changes of `buildContactUpdate`.
#[derive(Debug, Default, PartialEq)]
pub struct ContactUpdate {
	pub email: Option<String>,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: Option<&'static str>,
	/// Resubscribing clears `suppression_reason`, `suppressed_at` and
	/// `suppression_note`.
	pub clear_suppression: bool,
	pub unsuppressed_at: Option<NaiveDateTime>,
}

/// `buildContactUpdate`: pure, so the consent rules are tested without a
/// database.
pub fn build_update(
	existing_status: &str,
	existing_suppression_reason: Option<&str>,
	input: &UpdateContact,
	now: NaiveDateTime,
) -> ContactUpdate {
	let mut update = ContactUpdate {
		email: input.email.as_deref().map(normalize),
		first_name: input.first_name.clone(),
		last_name: input.last_name.clone(),
		status: input.status,
		..ContactUpdate::default()
	};
	if input.status == Some("subscribed") {
		update.clear_suppression = true;
		// Org-level override of other orgs' suppression for this address
		// (step-2b-check-suppressions in the mail service).
		if existing_status == "blocked" || existing_suppression_reason.is_some() {
			update.unsuppressed_at = Some(now);
		}
	}
	update
}

pub struct Updated {
	pub response: ContactResponse,
	pub lifecycle: LifecyclePayload,
	pub previous_status: String,
	pub changes: Vec<FieldChange>,
}

pub async fn update(
	state: &AppState,
	organization_id: &str,
	contact_id: &str,
	input: UpdateContact,
) -> ApiResult<Updated> {
	let mut tx = state.db.begin().await.map_err(errors::database)?;
	let existing: Option<ContactRow> = sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
		 FOR UPDATE"
	))
	.bind(contact_id)
	.bind(organization_id)
	.fetch_optional(&mut *tx)
	.await
	.map_err(errors::database)?;
	let Some(existing) = existing else {
		return Err(errors::contact_not_found());
	};

	// Snapshot for the audit entry's field-level diff.
	let before = properties::typed_properties(&mut tx, contact_id, organization_id)
		.await
		.map_err(errors::database)?;
	let email = input.email.as_deref().map(normalize);
	let changes = field_changes::compute(
		&Snapshot {
			email: &existing.email,
			first_name: existing.first_name.as_deref(),
			last_name: existing.last_name.as_deref(),
			status: &existing.status,
			properties: &before,
		},
		&Patch {
			email: email.as_deref(),
			first_name: input.first_name.as_deref(),
			last_name: input.last_name.as_deref(),
			status: input.status,
			properties: input.properties.as_ref(),
		},
	);

	let now = now();
	let set = build_update(
		&existing.status,
		existing.suppression_reason.as_deref(),
		&input,
		now,
	);
	let mut qb = QueryBuilder::<Postgres>::new("UPDATE contact SET updated_at = ");
	qb.push_bind(now);
	if let Some(email) = set.email {
		qb.push(", email = ").push_bind(email);
	}
	if let Some(first_name) = set.first_name {
		qb.push(", first_name = ").push_bind(first_name);
	}
	if let Some(last_name) = set.last_name {
		qb.push(", last_name = ").push_bind(last_name);
	}
	if let Some(status) = set.status {
		qb.push(", status = ")
			.push_bind(status)
			.push("::contact_status");
	}
	if set.clear_suppression {
		qb.push(", suppression_reason = NULL, suppressed_at = NULL, suppression_note = NULL");
	}
	if let Some(at) = set.unsuppressed_at {
		qb.push(", unsuppressed_at = ").push_bind(at);
	}
	qb.push(" WHERE id = ")
		.push_bind(contact_id.to_string())
		.push(" AND organization_id = ")
		.push_bind(organization_id.to_string())
		.push(format!(" RETURNING {CONTACT_COLUMNS}"));
	let updated: ContactRow = qb.build_query_as().fetch_one(&mut *tx).await.map_err(|e| {
		// The new address belongs to another contact (or its tombstone);
		// TS answered 500.
		if errors::is_unique_violation(&e) {
			errors::contact_already_exists()
		} else {
			errors::database(e)
		}
	})?;

	if let Some(props) = &input.properties {
		properties::upsert(
			&mut tx,
			contact_id,
			organization_id,
			&existing.user_id,
			props,
		)
		.await?;
	}
	let properties = properties::typed_properties(&mut tx, contact_id, organization_id)
		.await
		.map_err(errors::database)?;
	tx.commit().await.map_err(errors::database)?;

	// `groups` and `channels` are always empty in this response, as in TS.
	let mut response = ContactResponse::from_row(&updated, properties, Vec::new(), Vec::new());
	response.event = Some(webhook_events::CONTACT_UPDATE);
	Ok(Updated {
		lifecycle: updated.lifecycle(organization_id),
		response,
		previous_status: existing.status,
		changes,
	})
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;

	use super::*;

	fn input(status: Option<&'static str>) -> UpdateContact {
		UpdateContact {
			email: Some(" Bob@X.com ".into()),
			first_name: None,
			last_name: Some(String::new()),
			status,
			properties: None,
		}
	}

	#[test]
	fn resubscribing_a_suppressed_contact_records_the_override() {
		let now = DateTime::from_timestamp(1_700_000_000, 0)
			.unwrap()
			.naive_utc();
		let set = build_update("blocked", None, &input(Some("subscribed")), now);
		assert_eq!(set.email.as_deref(), Some("bob@x.com"));
		assert_eq!(set.last_name.as_deref(), Some(""));
		assert!(set.clear_suppression);
		assert_eq!(set.unsuppressed_at, Some(now));

		let set = build_update(
			"subscribed",
			Some("hard_bounce"),
			&input(Some("subscribed")),
			now,
		);
		assert_eq!(set.unsuppressed_at, Some(now));

		let set = build_update("unsubscribed", None, &input(Some("subscribed")), now);
		assert!(set.clear_suppression);
		assert_eq!(set.unsuppressed_at, None);

		let set = build_update("blocked", None, &input(Some("unsubscribed")), now);
		assert!(!set.clear_suppression);
		assert_eq!(set.unsuppressed_at, None);
	}
}
