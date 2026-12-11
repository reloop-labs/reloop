//! `POST` / `DELETE /group/{group_id}`: add a contact to a group or remove
//! it. The contact is named by `contact_id` or `email` (matched lowercased).

use axum::{
	body::Bytes,
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use serde_json::Value;
use sqlx::PgPool;

use super::{
	channel_membership::find_contact,
	errors,
	field_changes::FieldChange,
	models::GroupMembershipResponse,
	shared::{Audit, Audited, CONTACT, Call, now, webhook_events},
	validate::{self, ContactRef},
};
use crate::state::AppState;

pub const ADD_AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "added_to_group",
	success_status: 200,
};

pub const REMOVE_AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "removed_from_group",
	success_status: 200,
};

/// Add Contact Group
///
/// Adds a contact to a group by ID or email
#[utoipa::path(
	post,
	path = "/v1/group/{group_id}",
	tag = "Contact",
	operation_id = "postApiContactsV1GroupByGroup_id",
	params(("group_id" = String, Path, description = "Group ID")),
	request_body(content = Object, description = "contact_id or email"),
	responses(
		(status = 200, body = GroupMembershipResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn add_contact_to_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let reference = validate::group_membership_body(body.as_ref())?;
		call.require_full_access().await?;
		add(&state.db, call.org(), &group_id, &reference).await
	}
	.await;
	call.respond_audited(ADD_AUDIT, result)
}

pub async fn add(
	db: &PgPool,
	organization_id: &str,
	group_id: &str,
	reference: &ContactRef,
) -> ApiResult<Audited<GroupMembershipResponse>> {
	if reference.is_empty() {
		return Err(errors::contact_reference_missing());
	}
	let group_name: Option<String> = sqlx::query_scalar(
		r#"SELECT name FROM "group" WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"#,
	)
	.bind(group_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;
	let Some(group_name) = group_name else {
		return Err(errors::group_not_found(group_id));
	};
	let Some(contact) = find_contact(db, organization_id, reference)
		.await
		.map_err(errors::database)?
	else {
		return Err(errors::contact_not_found());
	};

	let response = GroupMembershipResponse {
		success: true,
		object: "contact",
		id: contact.id.clone(),
		group_id: group_id.to_string(),
		group_name: Some(group_name.clone()),
		event: webhook_events::CONTACT_UPDATE,
	};

	// One statement: insert, or revive a removed membership. An active one
	// is left alone, and then no row comes back.
	let changed: Option<bool> = sqlx::query_scalar(
		"INSERT INTO contact_group
		   (id, contact_id, group_id, organization_id, user_id, created_at, updated_at)
		 VALUES ($1, $2, $3, $4, $5, $6, $6)
		 ON CONFLICT (contact_id, group_id)
		 DO UPDATE SET deleted_at = NULL, updated_at = $6
		   WHERE contact_group.deleted_at IS NOT NULL
		 RETURNING true",
	)
	.bind(format!("cgr_{}", cuid2::create_id()))
	.bind(&contact.id)
	.bind(group_id)
	.bind(organization_id)
	.bind(&contact.user_id)
	.bind(now())
	.fetch_optional(db)
	.await
	.map_err(errors::database)?;

	// History only when membership actually changed (not idempotent re-adds).
	if changed.is_none() {
		return Ok(Audited::new(response));
	}
	let changes = vec![FieldChange::new(
		"group",
		Value::Null,
		Value::String(group_name),
		"Group",
	)];
	Ok(Audited::with_changes(response, changes))
}

/// Delete Contact Group
///
/// Deletes a contact from a group by ID or email
#[utoipa::path(
	delete,
	path = "/v1/group/{group_id}",
	tag = "Contact",
	operation_id = "deleteApiContactsV1GroupByGroup_id",
	params(("group_id" = String, Path, description = "Group ID")),
	request_body(content = Object, description = "contact_id or email"),
	responses(
		(status = 200, body = GroupMembershipResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn remove_contact_from_group(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
	body: Bytes,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let body = call.json_body(&body)?;
		let reference = validate::group_membership_body(body.as_ref())?;
		call.require_full_access().await?;
		remove(&state.db, call.org(), &group_id, &reference).await
	}
	.await;
	call.respond_audited(REMOVE_AUDIT, result)
}

pub async fn remove(
	db: &PgPool,
	organization_id: &str,
	group_id: &str,
	reference: &ContactRef,
) -> ApiResult<Audited<GroupMembershipResponse>> {
	if reference.is_empty() {
		return Err(errors::contact_reference_missing());
	}
	let Some(contact) = find_contact(db, organization_id, reference)
		.await
		.map_err(errors::database)?
	else {
		return Err(errors::contact_not_found());
	};
	// As in TS, a soft-deleted (or missing) group is not an error here.
	let group_name: Option<String> =
		sqlx::query_scalar(r#"SELECT name FROM "group" WHERE id = $1 AND organization_id = $2"#)
			.bind(group_id)
			.bind(organization_id)
			.fetch_optional(db)
			.await
			.map_err(errors::database)?;
	let now = now();
	let removed = sqlx::query(
		"UPDATE contact_group SET deleted_at = $4, updated_at = $4
		 WHERE contact_id = $1 AND group_id = $2 AND organization_id = $3 AND deleted_at IS NULL",
	)
	.bind(&contact.id)
	.bind(group_id)
	.bind(organization_id)
	.bind(now)
	.execute(db)
	.await
	.map_err(errors::database)?
	.rows_affected()
		> 0;

	let label = group_name.clone().unwrap_or_else(|| group_id.to_string());
	let response = GroupMembershipResponse {
		success: true,
		object: "contact",
		id: contact.id,
		group_id: group_id.to_string(),
		group_name,
		event: webhook_events::CONTACT_UPDATE,
	};
	// History only when an active membership was removed.
	let changes = if removed {
		vec![FieldChange::new(
			"group",
			Value::String(label),
			Value::Null,
			"Group",
		)]
	} else {
		Vec::new()
	};
	Ok(Audited::with_changes(response, changes))
}
