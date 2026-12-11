//! `POST /create`: create a contact, or restore its tombstone.
//!
//! The address is stored trimmed and lowercased. A soft-deleted contact
//! with the same address is restored, keeping its opt-out or suppression
//! (the request can only make it more restrictive). Channels whose default
//! is `opt_in` enroll the contact, but never over a recorded opt-out.

use axum::{body::Bytes, extract::State, response::Response};
use indexmap_order::ordered_channels;
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth, email_address::normalize};
use sqlx::PgConnection;

use super::{
	consent::restored_status,
	errors,
	models::{CONTACT_COLUMNS, ChannelRef, ContactResponse, ContactRow, subscription_of},
	properties,
	shared::{
		Audit, Audited, CONTACT, Call, bus_events, iso, iso_opt, now, publish, webhook_events,
	},
	validate::{self, ChannelInput, CreateContact},
};
use crate::state::AppState;

pub const AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "created",
	success_status: 201,
};

/// Create Contact
///
/// Creates contact
#[utoipa::path(
	post,
	path = "/v1/create",
	tag = "Contact",
	operation_id = "postApiContactsV1Create",
	request_body(content = Object, description = "email (required), firstName, lastName, status, properties, groupIds, channels"),
	responses(
		(status = 201, body = ContactResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn create_contact(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let input = validate::create_body(body.as_ref())?;
		call.require_full_access().await?;
		let created = create(&state, call.org(), call.user_id(), input).await?;
		publish(&state, bus_events::CONTACT_CREATED, &created.lifecycle).await;
		Ok(Audited::new(created.response))
	}
	.await;
	call.respond_audited(AUDIT, result)
}

pub struct Created {
	pub response: ContactResponse,
	pub lifecycle: super::shared::LifecyclePayload,
}

/// Steps 1-6 of `createContactController`, in one transaction.
pub async fn create(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	input: CreateContact,
) -> ApiResult<Created> {
	let email = normalize(&input.email);
	let mut tx = state.db.begin().await.map_err(errors::database)?;

	// Step 1: an active contact is a conflict; a tombstone is restored.
	let rows: Vec<ContactRow> = sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact WHERE email = $1 AND organization_id = $2 LIMIT 2"
	))
	.bind(&email)
	.bind(organization_id)
	.fetch_all(&mut *tx)
	.await
	.map_err(errors::database)?;
	if rows.iter().any(|r| r.deleted_at.is_none()) {
		return Err(errors::contact_already_exists());
	}
	let tombstone = rows.into_iter().find(|r| r.deleted_at.is_some());

	// Step 2.
	let first_name = input.first_name.filter(|s| !s.is_empty());
	let last_name = input.last_name.filter(|s| !s.is_empty());
	let now = now();
	let contact: ContactRow = match tombstone {
		Some(previous) => {
			let status = restored_status(
				&previous.status,
				previous.suppression_reason.as_deref(),
				input.status,
			);
			sqlx::query_as(&format!(
				"UPDATE contact SET deleted_at = NULL, first_name = $2, last_name = $3,
				   status = $4::contact_status, updated_at = $5
				 WHERE id = $1 RETURNING {CONTACT_COLUMNS}"
			))
			.bind(&previous.id)
			.bind(&first_name)
			.bind(&last_name)
			.bind(status)
			.bind(now)
			.fetch_one(&mut *tx)
			.await
			.map_err(errors::database)?
		}
		None => sqlx::query_as(&format!(
			"INSERT INTO contact
			   (id, email, first_name, last_name, status, organization_id, user_id, created_at, updated_at)
			 VALUES ($1, $2, $3, $4, $5::contact_status, $6, $7, $8, $8)
			 RETURNING {CONTACT_COLUMNS}"
		))
		.bind(format!("con_{}", cuid2::create_id()))
		.bind(&email)
		.bind(&first_name)
		.bind(&last_name)
		.bind(input.status.unwrap_or("subscribed"))
		.bind(organization_id)
		.bind(user_id)
		.bind(now)
		.fetch_one(&mut *tx)
		.await
		// A concurrent create of the same address (TS answered 500).
		.map_err(|e| {
			if errors::is_unique_violation(&e) {
				errors::contact_already_exists()
			} else {
				errors::database(e)
			}
		})?,
	};

	// Step 3.
	if let Some(props) = input.properties.as_ref().filter(|p| !p.is_empty()) {
		properties::upsert(&mut tx, &contact.id, organization_id, user_id, props).await?;
	}
	// Step 4.
	if let Some(group_ids) = input.group_ids.as_ref().filter(|g| !g.is_empty()) {
		add_to_groups(&mut tx, &contact.id, group_ids, organization_id, user_id)
			.await
			.map_err(errors::database)?;
	}
	// Step 5.
	enroll_channels(
		&mut tx,
		&contact.id,
		input.channels.as_deref().unwrap_or_default(),
		organization_id,
	)
	.await
	.map_err(errors::database)?;
	// Step 6.
	let properties = properties::typed_properties(&mut tx, &contact.id, organization_id)
		.await
		.map_err(errors::database)?;
	let channels = enrolled_channels(&mut tx, &contact.id, organization_id)
		.await
		.map_err(errors::database)?;
	tx.commit().await.map_err(errors::database)?;

	let lifecycle = contact.lifecycle(organization_id);
	// `finalizeContactCreation_step6`: groups are always `[]` here, and
	// there is no `suppressionSource` / `suppressionNote`.
	let response = ContactResponse {
		object: "contact",
		id: contact.id.clone(),
		email: contact.email.clone(),
		first_name: contact.first_name.clone(),
		last_name: contact.last_name.clone(),
		status: contact.status.clone(),
		properties,
		groups: Vec::new(),
		channels,
		suppression_reason: contact.suppression_reason.clone(),
		suppressed_at: iso_opt(&contact.suppressed_at),
		suppression_source: None,
		suppression_note: None,
		created_at: iso(&contact.created_at),
		updated_at: iso(&contact.updated_at),
		event: Some(webhook_events::CONTACT_CREATE),
	};
	Ok(Created {
		response,
		lifecycle,
	})
}

/// Step 4: the org's live groups among `group_ids`; memberships of a
/// restored contact are revived instead of conflicting.
async fn add_to_groups(
	conn: &mut PgConnection,
	contact_id: &str,
	group_ids: &[String],
	organization_id: &str,
	user_id: &str,
) -> Result<(), sqlx::Error> {
	let valid: Vec<String> = sqlx::query_scalar(
		r#"SELECT id FROM "group" WHERE id = ANY($1) AND organization_id = $2 AND deleted_at IS NULL"#,
	)
	.bind(group_ids)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await?;
	if valid.len() < group_ids.len() {
		tracing::warn!(
			organization_id,
			dropped = group_ids.len() - valid.len(),
			"Dropped group IDs that do not belong to the organization"
		);
	}
	if valid.is_empty() {
		return Ok(());
	}
	let ids: Vec<String> = valid
		.iter()
		.map(|_| format!("cgr_{}", cuid2::create_id()))
		.collect();
	sqlx::query(
		"INSERT INTO contact_group
		   (id, contact_id, group_id, organization_id, user_id, created_at, updated_at)
		 SELECT id, $3, group_id, $4, $5, $6, $6
		 FROM UNNEST($1::text[], $2::text[]) AS t(id, group_id)
		 ON CONFLICT (contact_id, group_id) DO UPDATE SET deleted_at = NULL, updated_at = $6",
	)
	.bind(&ids)
	.bind(&valid)
	.bind(contact_id)
	.bind(organization_id)
	.bind(user_id)
	.bind(now())
	.execute(conn)
	.await?;
	Ok(())
}

/// Step 5: channels with `defaultSubscription = opt_in`, then the request's
/// channels (which win). A recorded opt-out is never re-enrolled.
async fn enroll_channels(
	conn: &mut PgConnection,
	contact_id: &str,
	requested: &[ChannelInput],
	organization_id: &str,
) -> Result<(), sqlx::Error> {
	let opt_in: Vec<String> = sqlx::query_scalar(
		"SELECT id FROM channel
		 WHERE organization_id = $1 AND default_subscription = 'opt_in' AND deleted_at IS NULL",
	)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await?;

	let valid: Vec<String> = if requested.is_empty() {
		Vec::new()
	} else {
		let ids: Vec<&str> = requested.iter().map(|c| c.channel_id.as_str()).collect();
		sqlx::query_scalar(
			"SELECT id FROM channel WHERE id = ANY($1) AND organization_id = $2 AND deleted_at IS NULL",
		)
		.bind(&ids)
		.bind(organization_id)
		.fetch_all(&mut *conn)
		.await?
	};

	let entries = ordered_channels(&opt_in, requested, &valid);
	if entries.is_empty() {
		return Ok(());
	}
	let ids: Vec<String> = entries
		.iter()
		.map(|_| format!("sub_{}", cuid2::create_id()))
		.collect();
	let channel_ids: Vec<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
	let statuses: Vec<&str> = entries
		.iter()
		.map(|(_, s)| {
			if *s == "opt_in" {
				"enrolled"
			} else {
				"unenrolled"
			}
		})
		.collect();
	sqlx::query(
		"INSERT INTO channel_subscription
		   (id, contact_id, channel_id, organization_id, status, created_at, updated_at)
		 SELECT id, $4, channel_id, $5, status::enrollment_status, $6, $6
		 FROM UNNEST($1::text[], $2::text[], $3::text[]) AS t(id, channel_id, status)
		 ON CONFLICT (contact_id, channel_id) DO UPDATE SET
		   status = CASE WHEN channel_subscription.status = 'unenrolled'
		            THEN 'unenrolled'::enrollment_status ELSE excluded.status END,
		   deleted_at = NULL,
		   updated_at = $6",
	)
	.bind(&ids)
	.bind(&channel_ids)
	.bind(&statuses)
	.bind(contact_id)
	.bind(organization_id)
	.bind(now())
	.execute(conn)
	.await?;
	Ok(())
}

/// The contact's live enrollments in live channels.
pub async fn enrolled_channels(
	conn: &mut PgConnection,
	contact_id: &str,
	organization_id: &str,
) -> Result<Vec<ChannelRef>, sqlx::Error> {
	let rows: Vec<(String, String, String)> = sqlx::query_as(
		"SELECT c.id, c.name, cs.status::text
		 FROM channel_subscription cs JOIN channel c ON cs.channel_id = c.id
		 WHERE cs.contact_id = $1 AND cs.organization_id = $2
		   AND cs.deleted_at IS NULL AND c.deleted_at IS NULL",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_all(conn)
	.await?;
	Ok(rows
		.into_iter()
		.map(|(id, name, status)| ChannelRef {
			id,
			name,
			subscription: subscription_of(&status),
		})
		.collect())
}

/// The JS `Map` semantics of step 5: opt-in defaults first, explicit
/// channels overwrite a default's value in place or append.
mod indexmap_order {
	use super::ChannelInput;

	pub fn ordered_channels(
		opt_in: &[String],
		requested: &[ChannelInput],
		valid: &[String],
	) -> Vec<(String, &'static str)> {
		let mut entries: Vec<(String, &'static str)> =
			opt_in.iter().map(|id| (id.clone(), "opt_in")).collect();
		for channel in requested {
			if !valid.contains(&channel.channel_id) {
				continue;
			}
			match entries.iter_mut().find(|(id, _)| *id == channel.channel_id) {
				Some(entry) => entry.1 = channel.subscription,
				None => entries.push((channel.channel_id.clone(), channel.subscription)),
			}
		}
		entries
	}

	#[cfg(test)]
	mod tests {
		use super::*;

		#[test]
		fn explicit_channels_win_and_duplicates_collapse() {
			let requested = vec![
				ChannelInput {
					channel_id: "b".into(),
					subscription: "opt_out",
				},
				ChannelInput {
					channel_id: "c".into(),
					subscription: "opt_in",
				},
				ChannelInput {
					channel_id: "x".into(),
					subscription: "opt_in",
				},
				ChannelInput {
					channel_id: "c".into(),
					subscription: "opt_out",
				},
			];
			let entries = ordered_channels(
				&["a".into(), "b".into()],
				&requested,
				&["b".into(), "c".into()],
			);
			assert_eq!(
				entries,
				[
					("a".to_string(), "opt_in"),
					("b".to_string(), "opt_out"),
					("c".to_string(), "opt_out")
				]
			);
		}
	}
}
