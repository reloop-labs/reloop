//! The contact an enroll or track call is about (`lib/automation/
//! resolve-contact.ts`): by id, or by email, creating or restoring it.

use reloop_service::{bus::events, email_address};
use serde_json::json;

use crate::{db, js, models::ContactRow, state::AppState};

pub enum Resolved {
	Found {
		contact: ContactRow,
		created: bool,
	},
	/// Neither `contactId` nor `email` was given.
	Required,
	NotFound,
}

pub struct ContactInput<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub contact_id: Option<&'a str>,
	pub email: Option<&'a str>,
	pub first_name: Option<&'a str>,
	pub last_name: Option<&'a str>,
}

/// `firstName?.trim() || null`.
fn clean(value: Option<&str>) -> Option<&str> {
	value.map(js::js_trim).filter(|v| !v.is_empty())
}

/// `resolveOrCreateContact`. A `contactId` must name a live contact of the
/// organization. An email finds the organization's contact with it, brings
/// back a soft-deleted one (as the TS did), or creates a subscribed one;
/// both of the latter publish `contact.created`.
pub async fn resolve_or_create(
	state: &AppState,
	input: ContactInput<'_>,
) -> sqlx::Result<Resolved> {
	let contact_id = clean(input.contact_id);
	let email = input
		.email
		.map(email_address::normalize)
		.filter(|e| !e.is_empty());

	if let Some(id) = contact_id {
		return Ok(
			match db::find_live_contact(&state.db, id, input.organization_id).await? {
				Some(contact) => Resolved::Found {
					contact,
					created: false,
				},
				None => Resolved::NotFound,
			},
		);
	}
	let Some(email) = email else {
		return Ok(Resolved::Required);
	};
	let first_name = clean(input.first_name);
	let last_name = clean(input.last_name);

	if let Some(existing) =
		db::find_contact_by_email(&state.db, &email, input.organization_id).await?
	{
		if existing.deleted_at.is_none() {
			return Ok(Resolved::Found {
				contact: existing,
				created: false,
			});
		}
		return Ok(
			match db::restore_contact(
				&state.db,
				&existing.id,
				input.organization_id,
				first_name,
				last_name,
			)
			.await?
			{
				Some(restored) => {
					publish_created(state, &restored).await;
					Resolved::Found {
						contact: restored,
						created: true,
					}
				}
				// Restored by someone else meanwhile.
				None => match db::find_live_contact(&state.db, &existing.id, input.organization_id)
					.await?
				{
					Some(contact) => Resolved::Found {
						contact,
						created: false,
					},
					None => Resolved::NotFound,
				},
			},
		);
	}

	match db::insert_contact(
		&state.db,
		input.organization_id,
		input.user_id,
		&email,
		first_name,
		last_name,
	)
	.await?
	{
		Some(created) => {
			publish_created(state, &created).await;
			Ok(Resolved::Found {
				contact: created,
				created: true,
			})
		}
		// Created concurrently: use that one if it is live.
		None => Ok(
			match db::find_contact_by_email(&state.db, &email, input.organization_id).await? {
				Some(raced) if raced.deleted_at.is_none() => Resolved::Found {
					contact: raced,
					created: false,
				},
				_ => Resolved::NotFound,
			},
		),
	}
}

/// `contact.created`, as the TS published it. A failure is only logged.
async fn publish_created(state: &AppState, contact: &ContactRow) {
	let payload = json!({
		"organizationId": contact.organization_id,
		"contactId": contact.id,
		"email": contact.email,
		"firstName": contact.first_name,
		"lastName": contact.last_name,
		"status": contact.status,
	});
	if let Err(error) = state.bus.publish(events::CONTACT_CREATED, &payload).await {
		tracing::error!(
			contact_id = %contact.id,
			error = %format!("{error:#}"),
			"Failed to publish CONTACT_CREATED from automation enroll"
		);
	}
}
