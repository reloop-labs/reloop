//! `POST /v1/sending-ips/{sendingIpId}/notify-owner`
//! (`notifyDedicatedIpOwnerController`): tells the organization's owner
//! about their dedicated IP with a message in their support chat and an
//! email (queued for the email service over NATS).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, bus::events};
use serde_json::json;
use sqlx::Acquire;

use super::{
	db, errors,
	models::NotifyOwnerResponse,
	warmup::{self, Notice, NoticeWarmup},
};
use crate::{
	audit::{AdminAuditEntry, now_millis, set_admin_audit_metadata},
	models::SenderRole,
	routes::support::{
		hub::ConversationUpdate,
		service::{self, NewMessage},
	},
	state::AppState,
};

/// Email the org owner about their dedicated IP and post it in their support chat
///
/// Posts a message in the owner's support conversation (created if needed)
/// and queues the "dedicated IP assigned" email. The audit row is written
/// first, in a transaction that stays open while the owner is notified: if
/// it cannot be written nothing is sent, and if the support message fails
/// nothing is kept. `emailQueued` is false when the email could not be
/// queued (the chat message is still sent). Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/sending-ips/{sendingIpId}/notify-owner",
	tag = "Admin",
	operation_id = "postApiAdminV1Sending-ipsBySendingIpIdNotify-owner",
	params(("sendingIpId" = String, Path)),
	responses(
		(status = 200, body = NotifyOwnerResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn notify_owner(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
) -> ApiResult<Json<NotifyOwnerResponse>> {
	let row = db::get(&state.db, &sending_ip_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::ip_not_found(&sending_ip_id))?;
	let (Some(assignment_id), Some(organization_id)) = (
		row.assignment_id.clone(),
		row.assignment_organization_id.clone(),
	) else {
		return Err(errors::not_assigned(&sending_ip_id));
	};
	let owner = db::owner(&state.db, &organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::no_owner(&organization_id))?;

	let notice_warmup = row.warmup().and_then(|(_, state)| {
		(state.status != "completed").then(|| NoticeWarmup {
			day: warmup::progress(&state, now_millis()).day,
			total_days: state.schedule.iter().map(|p| p.end_day).max().unwrap_or(0),
			overflow: state.overflow.clone(),
		})
	});
	let organization_name = row
		.organization_name
		.clone()
		.unwrap_or_else(|| "Your organization".to_string());
	let body = warmup::support_message(&Notice {
		owner_name: Some(owner.name.as_str()),
		organization_name: &organization_name,
		address: &row.address,
		hostname: &row.hostname,
		warmup: notice_warmup.as_ref(),
	});

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let audit_id = AdminAuditEntry::new(&ctx.user_id, "sending_ip.notify_owner", "sending_ip")
		.resource(&row.id)
		.organization(&organization_id)
		.metadata(json!({ "ownerUserId": owner.id }))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;

	// Support message first: a failure here aborts before any email is
	// queued. The conversation is created in a savepoint, so losing the
	// creation race only rolls that back and the winner's thread is used.
	let thread_id = {
		let mut savepoint = (&mut *tx).begin().await.map_err(ApiError::internal)?;
		match service::get_or_create_my_conversation(
			&mut savepoint,
			&owner.id,
			Some(&organization_id),
		)
		.await
		{
			Ok(created) => {
				savepoint.commit().await.map_err(ApiError::internal)?;
				created.conversation.id
			}
			Err(error) => {
				savepoint.rollback().await.map_err(ApiError::internal)?;
				service::get_my_conversation(&mut tx, &owner.id)
					.await?
					.conversation
					.ok_or(error)?
					.id
			}
		}
	};
	let created = service::create_message(
		&state,
		&mut tx,
		NewMessage {
			conversation_id: &thread_id,
			sender_user_id: &ctx.user_id,
			sender_role: SenderRole::Admin,
			body: &body,
			is_platform_admin: true,
		},
	)
	.await?;

	let email_queued = match state
		.bus
		.publish(
			events::DEDICATED_IP_OWNER_NOTIFIED,
			&json!({
				"assignmentId": assignment_id,
				"organizationId": organization_id,
				"organizationName": organization_name,
				"ownerEmail": owner.email,
				"ownerName": owner.name,
				"address": row.address,
				"hostname": row.hostname,
				"warmup": notice_warmup,
			}),
		)
		.await
	{
		Ok(()) => true,
		Err(error) => {
			tracing::error!(
				sending_ip_id = %sending_ip_id,
				error = %format!("{error:#}"),
				"Failed to publish DEDICATED_IP_OWNER_NOTIFIED; support message sent but email not queued"
			);
			false
		}
	};

	set_admin_audit_metadata(
		&mut *tx,
		&audit_id,
		&json!({
			"ownerUserId": owner.id,
			"conversationId": thread_id,
			"emailQueued": email_queued,
		}),
	)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	// Live clients hear about the message only once it is committed.
	state
		.support
		.broadcast_conversation_update(ConversationUpdate {
			conversation_id: &thread_id,
			conversation_for_admin: &created.conversation_for_admin,
			conversation_for_user: &created.conversation_for_user,
			message: Some(&created.message),
		});

	Ok(Json(NotifyOwnerResponse {
		owner_email: owner.email,
		conversation_id: thread_id,
		support_message_sent: true,
		email_queued,
	}))
}
