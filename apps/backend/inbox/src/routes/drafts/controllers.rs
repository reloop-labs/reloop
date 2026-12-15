//! `drafts.controllers.ts`.

use reloop_service::{ApiError, ApiResult};
use serde_json::Value;

use super::{
	db::{self, DraftPatch, NewDraft},
	errors,
	models::{DraftBody, DraftItem, DraftKind, ListDraftsQuery},
};
use crate::{
	models::{SuccessResponse, now_millis},
	state::AppState,
};

fn to_json<T: serde::Serialize>(value: &T) -> ApiResult<Value> {
	serde_json::to_value(value).map_err(ApiError::internal)
}

/// `assertMailbox`: 404 unless the mailbox belongs to the organization.
async fn assert_mailbox(
	state: &AppState,
	mailbox_id: &str,
	organization_id: &str,
) -> ApiResult<()> {
	if crate::mailstore::access::mailbox_exists(&state.db, mailbox_id, organization_id).await? {
		Ok(())
	} else {
		Err(crate::errors::mailbox_not_found(mailbox_id))
	}
}

/// `listDraftsController`.
pub async fn list_drafts(
	state: &AppState,
	organization_id: &str,
	filters: &ListDraftsQuery,
) -> ApiResult<Vec<DraftItem>> {
	let rows = db::list(
		&state.db,
		organization_id,
		filters.mailbox_id.as_deref(),
		filters.thread_id.as_deref(),
		filters.kind,
	)
	.await
	.map_err(ApiError::internal)?;
	Ok(rows.into_iter().map(DraftItem::from).collect())
}

/// `getDraftController`.
pub async fn get_draft(state: &AppState, id: &str, organization_id: &str) -> ApiResult<DraftItem> {
	db::find(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.map(DraftItem::from)
		.ok_or_else(|| errors::draft_not_found(id))
}

/// `createDraftController`. `mailbox_id` is the body's required field.
pub async fn create_draft(
	state: &AppState,
	organization_id: &str,
	mailbox_id: &str,
	input: DraftBody,
) -> ApiResult<DraftItem> {
	assert_mailbox(state, mailbox_id, organization_id).await?;
	let id = format!("cdrft_{}", cuid2::create_id());
	let draft = db::insert(
		&state.db,
		NewDraft {
			id: &id,
			organization_id,
			mailbox_id,
			kind: input.kind.unwrap_or(DraftKind::Compose),
			thread_id: input.thread_id.as_ref().and_then(Option::as_deref),
			in_reply_to_message_id: input
				.in_reply_to_message_id
				.as_ref()
				.and_then(Option::as_deref),
			to: to_json(&input.to.unwrap_or_default())?,
			cc: to_json(&input.cc.unwrap_or_default())?,
			bcc: to_json(&input.bcc.unwrap_or_default())?,
			subject: input.subject.as_deref().unwrap_or_default(),
			html: input.html.as_deref().unwrap_or_default(),
			text: input.text.as_deref().unwrap_or_default(),
			attachments: to_json(&input.attachments.unwrap_or_default())?,
		},
	)
	.await
	.map_err(ApiError::internal)?
	.ok_or_else(errors::create_failed)?;
	tracing::info!("[DRAFT] Created draft {}", draft.id);
	Ok(draft.into())
}

/// `updateDraftController`.
pub async fn update_draft(
	state: &AppState,
	id: &str,
	organization_id: &str,
	updates: DraftBody,
) -> ApiResult<DraftItem> {
	db::find(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::draft_not_found(id))?;
	if let Some(mailbox_id) = &updates.mailbox_id {
		assert_mailbox(state, mailbox_id, organization_id).await?;
	}
	let patch = DraftPatch {
		mailbox_id: updates.mailbox_id,
		kind: updates.kind,
		thread_id: updates.thread_id,
		in_reply_to_message_id: updates.in_reply_to_message_id,
		to: updates.to.as_ref().map(to_json).transpose()?,
		cc: updates.cc.as_ref().map(to_json).transpose()?,
		bcc: updates.bcc.as_ref().map(to_json).transpose()?,
		subject: updates.subject,
		html: updates.html,
		text: updates.text,
		attachments: updates.attachments.as_ref().map(to_json).transpose()?,
	};
	if patch.is_empty() {
		return Err(crate::errors::no_values_to_set());
	}
	let updated = db::update(&state.db, id, patch, now_millis())
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(errors::update_failed)?;
	tracing::info!("[DRAFT] Updated draft {id}");
	Ok(updated.into())
}

/// `deleteDraftController`.
pub async fn delete_draft(
	state: &AppState,
	id: &str,
	organization_id: &str,
) -> ApiResult<SuccessResponse> {
	db::find(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::draft_not_found(id))?;
	db::delete(&state.db, id)
		.await
		.map_err(ApiError::internal)?;
	tracing::info!("[DRAFT] Deleted draft {id}");
	Ok(SuccessResponse::with_id(id))
}
