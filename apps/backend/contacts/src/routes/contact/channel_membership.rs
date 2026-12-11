//! `POST` / `PATCH /channel/{channel_id}`: enroll a contact in a channel or
//! change its enrollment. The contact is named by `contact_id` or `email`
//! (matched lowercased).

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use serde_json::Value;
use sqlx::PgPool;

use super::{
	errors,
	field_changes::FieldChange,
	models::{
		AddContactToChannelResponse, CONTACT_COLUMNS, ContactRow, ContactRowJson,
		UpdateContactChannelResponse,
	},
	shared::{Audit, Audited, CONTACT, Call, now, webhook_events},
	validate::{self, ContactRef},
};
use crate::state::AppState;

pub const ADD_AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "added_to_channel",
	success_status: 201,
};

pub const UPDATE_AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "updated_channel",
	success_status: 200,
};

/// The live contact named by `reference` (`contact_id` first).
pub async fn find_contact(
	db: &PgPool,
	organization_id: &str,
	reference: &ContactRef,
) -> Result<Option<ContactRow>, sqlx::Error> {
	let (column, value) = match (&reference.contact_id, &reference.email) {
		(Some(id), _) if !id.is_empty() => ("id", id.clone()),
		(_, Some(email)) => ("email", email.to_lowercase()),
		_ => return Ok(None),
	};
	sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact
		 WHERE {column} = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(value)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

fn target_status(subscription: &str) -> &'static str {
	if subscription == "opt_out" {
		"unenrolled"
	} else {
		"enrolled"
	}
}

#[derive(sqlx::FromRow)]
struct Subscription {
	id: String,
	status: String,
	deleted: bool,
}

/// Add Contact Channel
///
/// Creates a contact (if not exists) and enrolls them in a channel in one operation
#[utoipa::path(
	post,
	path = "/v1/channel/{channel_id}",
	tag = "Contact",
	operation_id = "postApiContactsV1ChannelByChannel_id",
	params(("channel_id" = String, Path, description = "Channel ID")),
	request_body(content = Object, description = "contact_id or email, and subscription (opt_in by default)"),
	responses(
		(status = 201, body = AddContactToChannelResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn add_contact_to_channel(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(channel_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let (reference, subscription) = validate::add_to_channel_body(body.as_ref())?;
		call.require_full_access().await?;
		add(&state.db, call.org(), &channel_id, &reference, subscription)
			.await
			.map(Audited::new)
	}
	.await;
	call.respond_audited(ADD_AUDIT, result)
}

pub async fn add(
	db: &PgPool,
	organization_id: &str,
	channel_id: &str,
	reference: &ContactRef,
	subscription: &str,
) -> ApiResult<AddContactToChannelResponse> {
	if reference.is_empty() {
		return Err(errors::contact_reference_missing());
	}
	let channel: Option<String> = sqlx::query_scalar(
		"SELECT id FROM channel WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(channel_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;
	if channel.is_none() {
		return Err(errors::channel_not_found(channel_id));
	}
	let Some(contact) = find_contact(db, organization_id, reference)
		.await
		.map_err(errors::database)?
	else {
		return Err(errors::contact_not_found());
	};

	// Soft-deleted rows too, so they are restored instead of conflicting.
	let existing: Option<Subscription> = sqlx::query_as(
		"SELECT id, status::text AS status, deleted_at IS NOT NULL AS deleted
		 FROM channel_subscription WHERE contact_id = $1 AND channel_id = $2 LIMIT 1",
	)
	.bind(&contact.id)
	.bind(channel_id)
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;

	let target = target_status(subscription);
	let now = now();
	let subscription_id = match existing {
		Some(existing) => {
			if !existing.deleted && existing.status == target {
				return Err(errors::subscription_already_exists());
			}
			sqlx::query(
				"UPDATE channel_subscription
				 SET status = $2::enrollment_status, deleted_at = NULL, updated_at = $3 WHERE id = $1",
			)
			.bind(&existing.id)
			.bind(target)
			.bind(now)
			.execute(db)
			.await
			.map_err(errors::database)?;
			existing.id
		}
		None => sqlx::query_scalar(
			"INSERT INTO channel_subscription
			   (id, contact_id, channel_id, organization_id, status, created_at, updated_at)
			 VALUES ($1, $2, $3, $4, $5::enrollment_status, $6, $6)
			 ON CONFLICT (contact_id, channel_id)
			 DO UPDATE SET status = excluded.status, deleted_at = NULL, updated_at = $6
			 RETURNING id",
		)
		.bind(format!("sub_{}", cuid2::create_id()))
		.bind(&contact.id)
		.bind(channel_id)
		.bind(organization_id)
		.bind(target)
		.bind(now)
		.fetch_one(db)
		.await
		.map_err(errors::database)?,
	};

	Ok(AddContactToChannelResponse {
		contact: ContactRowJson::from(&contact),
		subscription_id,
		event: webhook_events::CONTACT_UPDATE,
	})
}

/// Update Contact Channel
///
/// Updates a contact's enrollment status in a channel
#[utoipa::path(
	patch,
	path = "/v1/channel/{channel_id}",
	tag = "Contact",
	operation_id = "patchApiContactsV1ChannelByChannel_id",
	params(("channel_id" = String, Path, description = "Channel ID")),
	request_body(content = Object, description = "contact_id or email, and subscription (opt_in or opt_out)"),
	responses(
		(status = 200, body = UpdateContactChannelResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn update_contact_channel(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(channel_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let (reference, subscription) = validate::update_channel_body(body.as_ref())?;
		call.require_full_access().await?;
		update(&state.db, call.org(), &channel_id, &reference, subscription).await
	}
	.await;
	call.respond_audited(UPDATE_AUDIT, result)
}

pub async fn update(
	db: &PgPool,
	organization_id: &str,
	channel_id: &str,
	reference: &ContactRef,
	subscription: &'static str,
) -> ApiResult<Audited<UpdateContactChannelResponse>> {
	if reference.is_empty() {
		return Err(errors::contact_reference_missing());
	}
	let Some(contact) = find_contact(db, organization_id, reference)
		.await
		.map_err(errors::database)?
	else {
		return Err(errors::contact_not_found());
	};
	// As in TS, a soft-deleted channel is still found here.
	let channel_name: Option<String> =
		sqlx::query_scalar("SELECT name FROM channel WHERE id = $1 AND organization_id = $2")
			.bind(channel_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
			.map_err(errors::database)?;
	let Some(channel_name) = channel_name else {
		return Err(errors::channel_not_found(channel_id));
	};

	let target = target_status(subscription);
	let existing: Option<Subscription> = sqlx::query_as(
		"SELECT id, status::text AS status, deleted_at IS NOT NULL AS deleted
		 FROM channel_subscription
		 WHERE contact_id = $1 AND channel_id = $2 AND organization_id = $3 LIMIT 1",
	)
	.bind(&contact.id)
	.bind(channel_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;

	let label = Value::String(channel_name.clone());
	let to = Value::String(subscription.to_string());
	let now = now();
	let mut changes = Vec::new();
	match existing {
		// Idempotent: nothing changes and nothing is recorded.
		Some(existing) if !existing.deleted && existing.status == target => {}
		Some(existing) => {
			sqlx::query(
				"UPDATE channel_subscription
				 SET status = $2::enrollment_status, deleted_at = NULL, updated_at = $3 WHERE id = $1",
			)
			.bind(&existing.id)
			.bind(target)
			.bind(now)
			.execute(db)
			.await
			.map_err(errors::database)?;
			let active = !existing.deleted;
			changes.push(FieldChange::new(
				"channel",
				if active { label.clone() } else { Value::Null },
				label,
				"Channel",
			));
			changes.push(FieldChange::new(
				"channel_subscription",
				if active {
					Value::String(existing.status)
				} else {
					Value::Null
				},
				to,
				"Subscription",
			));
		}
		None => {
			sqlx::query(
				"INSERT INTO channel_subscription
				   (id, contact_id, channel_id, organization_id, status, created_at, updated_at)
				 VALUES ($1, $2, $3, $4, $5::enrollment_status, $6, $6)
				 ON CONFLICT (contact_id, channel_id)
				 DO UPDATE SET status = excluded.status, deleted_at = NULL, updated_at = $6",
			)
			.bind(format!("sub_{}", cuid2::create_id()))
			.bind(&contact.id)
			.bind(channel_id)
			.bind(organization_id)
			.bind(target)
			.bind(now)
			.execute(db)
			.await
			.map_err(errors::database)?;
			changes.push(FieldChange::new("channel", Value::Null, label, "Channel"));
			changes.push(FieldChange::new(
				"channel_subscription",
				Value::Null,
				to,
				"Subscription",
			));
		}
	}

	Ok(Audited::with_changes(
		UpdateContactChannelResponse {
			success: true,
			id: contact.id,
			status: target,
			channel_id: channel_id.to_string(),
			channel_name: Some(channel_name),
			subscription: Some(subscription),
			event: webhook_events::CONTACT_UPDATE,
		},
		changes,
	))
}
