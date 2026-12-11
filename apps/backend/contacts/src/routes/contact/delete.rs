//! `DELETE /{contact_id}`: delete a contact, or keep a consent tombstone.
//!
//! A subscribed contact with no opt-out is hard-deleted. One that is
//! unsubscribed, blocked, system-suppressed or opted out of a channel keeps
//! a row with only its address and consent state (`deleted_at` set): mail's
//! suppression check ignores `deleted_at`, and a later create restores the
//! opt-out instead of starting over as "subscribed".

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use sqlx::PgConnection;

use super::{
	consent::must_keep_tombstone,
	errors,
	models::{CONTACT_COLUMNS, ContactRow, DeleteContactResponse},
	shared::{Audit, Audited, CONTACT, Call, bus_events, now, publish, webhook_events},
};
use crate::state::AppState;

pub const AUDIT: Audit = Audit {
	resource: &CONTACT,
	action: "deleted",
	success_status: 200,
};

/// Delete Contact
///
/// Removes a contact from the organization
#[utoipa::path(
	delete,
	path = "/v1/{contact_id}",
	tag = "Contact",
	operation_id = "deleteApiContactsV1ByContact_id",
	params(("contact_id" = String, Path, description = "Unique contact identifier")),
	responses(
		(status = 200, body = DeleteContactResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn delete_contact(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(contact_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		call.require_full_access().await?;
		let organization_id = call.org();
		let mut tx = state.db.begin().await.map_err(errors::database)?;
		let deleted = delete_or_tombstone(&mut tx, &contact_id, organization_id)
			.await
			.map_err(errors::database)?;
		let Some(deleted) = deleted else {
			return Err(errors::contact_not_found());
		};
		tx.commit().await.map_err(errors::database)?;
		publish(
			&state,
			bus_events::CONTACT_DELETED,
			&deleted.lifecycle(organization_id),
		)
		.await;
		ApiResult::Ok(Audited::new(DeleteContactResponse {
			success: true,
			object: "contact",
			id: deleted.id,
			event: webhook_events::CONTACT_DELETE,
		}))
	}
	.await;
	call.respond_audited(AUDIT, result)
}

/// `deleteOrTombstoneContact`: the contact as it was, or `None` when it is
/// not a live contact of the organization. The row is locked while its
/// state is read; run inside a transaction.
pub async fn delete_or_tombstone(
	conn: &mut PgConnection,
	contact_id: &str,
	organization_id: &str,
) -> Result<Option<ContactRow>, sqlx::Error> {
	let existing: Option<ContactRow> = sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL
		 LIMIT 1 FOR UPDATE"
	))
	.bind(contact_id)
	.bind(organization_id)
	.fetch_optional(&mut *conn)
	.await?;
	let Some(existing) = existing else {
		return Ok(None);
	};

	let unenrolled: bool = sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM channel_subscription
		   WHERE contact_id = $1 AND organization_id = $2 AND status = 'unenrolled')",
	)
	.bind(&existing.id)
	.bind(organization_id)
	.fetch_one(&mut *conn)
	.await?;

	if !must_keep_tombstone(
		&existing.status,
		existing.suppression_reason.as_deref(),
		unenrolled,
	) {
		sqlx::query("DELETE FROM contact WHERE id = $1")
			.bind(&existing.id)
			.execute(&mut *conn)
			.await?;
		return Ok(Some(existing));
	}

	// Keep the address and consent state only; everything else the org
	// stored about the person goes.
	sqlx::query("DELETE FROM contact_property_value WHERE contact_id = $1")
		.bind(&existing.id)
		.execute(&mut *conn)
		.await?;
	sqlx::query("DELETE FROM contact_group WHERE contact_id = $1")
		.bind(&existing.id)
		.execute(&mut *conn)
		.await?;
	sqlx::query(
		"DELETE FROM channel_subscription WHERE contact_id = $1 AND status <> 'unenrolled'",
	)
	.bind(&existing.id)
	.execute(&mut *conn)
	.await?;
	let now = now();
	sqlx::query(
		"UPDATE contact SET deleted_at = $2, first_name = NULL, last_name = NULL, updated_at = $2
		 WHERE id = $1",
	)
	.bind(&existing.id)
	.bind(now)
	.execute(&mut *conn)
	.await?;
	Ok(Some(existing))
}
