//! The TypeBox limits of `notes.routes.ts` that serde cannot express.
//! Failures are 422, as Elysia's validation errors.

use reloop_service::{ApiError, ApiResult};

use super::models::{CreateNoteBody, ReorderNotesBody, UpdateNoteBody};
use crate::{extract::field_error, js::len16};

fn invalid(path: &str, message: &str) -> ApiError {
	ApiError::validation("body", vec![field_error(path, message)])
}

fn content(value: &str) -> ApiResult<()> {
	if len16(value) < 1 {
		return Err(invalid(
			"/content",
			"Expected string length greater or equal to 1",
		));
	}
	Ok(())
}

fn color(value: Option<&str>) -> ApiResult<()> {
	if value.is_some_and(|c| len16(c) > 32) {
		return Err(invalid(
			"/color",
			"Expected string length less or equal to 32",
		));
	}
	Ok(())
}

pub fn create(body: &CreateNoteBody) -> ApiResult<()> {
	content(&body.content)?;
	color(body.color.as_deref())
}

pub fn update(body: &UpdateNoteBody) -> ApiResult<()> {
	if let Some(value) = &body.content {
		content(value)?;
	}
	color(body.color.as_deref())
}

pub fn reorder(body: &ReorderNotesBody) -> ApiResult<()> {
	if body.ordered_ids.is_empty() {
		return Err(invalid(
			"/orderedIds",
			"Expected array length greater or equal to 1",
		));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_json;

	#[test]
	fn create_limits() {
		let ok: CreateNoteBody =
			parse_json(br#"{"threadId":"thr_1","content":"x","color":"yellow"}"#).unwrap();
		assert!(create(&ok).is_ok());
		let empty: CreateNoteBody = parse_json(br#"{"threadId":"thr_1","content":""}"#).unwrap();
		let error = create(&empty).unwrap_err();
		assert_eq!(error.status, 422);
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/content");
		let long: CreateNoteBody = parse_json(
			format!(
				r#"{{"threadId":"t","content":"x","color":"{}"}}"#,
				"c".repeat(33)
			)
			.as_bytes(),
		)
		.unwrap();
		assert_eq!(
			create(&long).unwrap_err().body.errors.as_ref().unwrap()[0].path,
			"/color"
		);
		// Whitespace passes validation; the controller trims it.
		let blank: CreateNoteBody = parse_json(br#"{"threadId":"t","content":"  "}"#).unwrap();
		assert!(create(&blank).is_ok());
		assert_eq!(
			parse_json::<CreateNoteBody>(br#"{"content":"x"}"#)
				.unwrap_err()
				.status,
			422
		);
	}

	#[test]
	fn update_and_reorder_limits() {
		let empty: UpdateNoteBody = parse_json(b"{}").unwrap();
		assert!(update(&empty).is_ok());
		let bad: UpdateNoteBody = parse_json(br#"{"content":""}"#).unwrap();
		assert_eq!(update(&bad).unwrap_err().status, 422);
		assert_eq!(
			parse_json::<UpdateNoteBody>(br#"{"order":"1"}"#)
				.unwrap_err()
				.status,
			422
		);
		let none: ReorderNotesBody = parse_json(br#"{"threadId":"t","orderedIds":[]}"#).unwrap();
		assert_eq!(
			reorder(&none).unwrap_err().body.errors.as_ref().unwrap()[0].path,
			"/orderedIds"
		);
	}
}
