//! `notes.controllers.ts`. Routes check the API key scope; these check the
//! conversation exists in the organization's Dovecot mailbox.

use reloop_service::{ApiError, ApiResult, scope::js_trim};

use super::{
	db::{self, NewNote, NotePatch},
	errors,
	models::{CreateNoteBody, NoteItem, UpdateNoteBody},
};
use crate::{
	mailstore::service::require_thread, models::SuccessResponse, models::now_millis,
	scope::UNRESTRICTED, state::AppState,
};

/// `assertThread`.
async fn assert_thread(state: &AppState, thread_id: &str, organization_id: &str) -> ApiResult<()> {
	require_thread(state, organization_id, &UNRESTRICTED, thread_id).await
}

/// `listNotesController`.
pub async fn list_notes(
	state: &AppState,
	organization_id: &str,
	thread_id: &str,
) -> ApiResult<Vec<NoteItem>> {
	assert_thread(state, thread_id, organization_id).await?;
	let rows = db::list_for_thread(&state.db, organization_id, thread_id)
		.await
		.map_err(ApiError::internal)?;
	Ok(rows.into_iter().map(NoteItem::from).collect())
}

/// `existing.reduce((max, n) => Math.max(max, n.order), -1) + 1`.
pub fn next_order(orders: &[i32]) -> i32 {
	orders.iter().copied().fold(-1, i32::max).saturating_add(1)
}

/// `createNoteController`.
pub async fn create_note(
	state: &AppState,
	organization_id: &str,
	input: &CreateNoteBody,
) -> ApiResult<NoteItem> {
	assert_thread(state, &input.thread_id, organization_id).await?;
	let orders = db::orders_for_thread(&state.db, &input.thread_id)
		.await
		.map_err(ApiError::internal)?;
	let id = format!("note_{}", cuid2::create_id());
	// `input.color || "default"`.
	let color = input
		.color
		.as_deref()
		.filter(|c| !c.is_empty())
		.unwrap_or("default");
	let note = db::insert(
		&state.db,
		&NewNote {
			id: &id,
			thread_id: &input.thread_id,
			organization_id,
			content: js_trim(&input.content),
			color,
			is_pinned: input.is_pinned.unwrap_or(false),
			order: next_order(&orders),
		},
	)
	.await
	.map_err(ApiError::internal)?
	.ok_or_else(errors::create_failed)?;
	tracing::info!(
		"[NOTE] Created note {} on thread {}",
		note.id,
		input.thread_id
	);
	Ok(note.into())
}

/// A JS number written to the `integer` column: a fraction or an
/// out-of-range value made Postgres refuse the update (500).
fn integer_order(order: f64) -> ApiResult<i32> {
	if order.fract() != 0.0 || order < f64::from(i32::MIN) || order > f64::from(i32::MAX) {
		return Err(ApiError::internal(format!(
			"invalid input syntax for type integer: {order}"
		)));
	}
	Ok(order as i32)
}

/// `updateNoteController`.
pub async fn update_note(
	state: &AppState,
	id: &str,
	organization_id: &str,
	updates: UpdateNoteBody,
) -> ApiResult<NoteItem> {
	db::find(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::note_not_found(id))?;
	let patch = NotePatch {
		content: updates.content.as_deref().map(|c| js_trim(c).to_string()),
		color: updates.color,
		is_pinned: updates.is_pinned,
		order: updates.order.map(integer_order).transpose()?,
	};
	if patch.is_empty() {
		return Err(crate::errors::no_values_to_set());
	}
	let updated = db::update(&state.db, id, patch, now_millis())
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(errors::update_failed)?;
	tracing::info!("[NOTE] Updated note {id}");
	Ok(updated.into())
}

/// `deleteNoteController`.
pub async fn delete_note(
	state: &AppState,
	id: &str,
	organization_id: &str,
) -> ApiResult<SuccessResponse> {
	db::find(&state.db, id, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::note_not_found(id))?;
	db::delete(&state.db, id)
		.await
		.map_err(ApiError::internal)?;
	tracing::info!("[NOTE] Deleted note {id}");
	Ok(SuccessResponse::with_id(id))
}

/// `reorderNotesController`: each listed id that is a note of the thread
/// gets its position in `ordered_ids` as its order.
pub async fn reorder_notes(
	state: &AppState,
	organization_id: &str,
	thread_id: &str,
	ordered_ids: &[String],
) -> ApiResult<Vec<NoteItem>> {
	assert_thread(state, thread_id, organization_id).await?;
	let known = db::ids_on_thread(&state.db, organization_id, thread_id, ordered_ids)
		.await
		.map_err(ApiError::internal)?;
	let updated_at = now_millis();
	for (index, note_id) in ordered_ids.iter().enumerate() {
		if !known.contains(note_id) {
			continue;
		}
		let order = i32::try_from(index).map_err(ApiError::internal)?;
		db::set_order(&state.db, note_id, order, updated_at)
			.await
			.map_err(ApiError::internal)?;
	}
	tracing::info!("[NOTE] Reordered notes on thread {thread_id}");
	list_notes(state, organization_id, thread_id).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn new_notes_go_last() {
		assert_eq!(next_order(&[]), 0);
		assert_eq!(next_order(&[0, 4, 2]), 5);
		assert_eq!(next_order(&[-3]), 0);
	}

	#[test]
	fn order_must_fit_the_integer_column() {
		assert_eq!(integer_order(3.0).unwrap(), 3);
		assert_eq!(integer_order(-1.0).unwrap(), -1);
		assert_eq!(integer_order(1.5).unwrap_err().status, 500);
		assert_eq!(integer_order(1e10).unwrap_err().status, 500);
	}
}
