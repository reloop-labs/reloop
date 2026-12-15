//! `MailModel.noteItem` and the `thread_note` row.

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{de, models::iso_naive};

/// A `thread_note` row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NoteRow {
	pub id: String,
	pub thread_id: String,
	pub organization_id: String,
	pub content: String,
	pub color: String,
	pub is_pinned: bool,
	pub order: i32,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// `MailModel.noteItem`, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NoteItem {
	pub id: String,
	pub thread_id: String,
	pub organization_id: String,
	pub content: String,
	pub color: String,
	pub is_pinned: bool,
	pub order: i32,
	pub created_at: String,
	pub updated_at: String,
}

impl From<NoteRow> for NoteItem {
	fn from(row: NoteRow) -> Self {
		Self {
			id: row.id,
			thread_id: row.thread_id,
			organization_id: row.organization_id,
			content: row.content,
			color: row.color,
			is_pinned: row.is_pinned,
			order: row.order,
			created_at: iso_naive(&row.created_at),
			updated_at: iso_naive(&row.updated_at),
		}
	}
}

/// `GET /v1/notes` query.
#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListNotesQuery {
	pub thread_id: String,
}

/// `POST /v1/notes` body.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateNoteBody {
	pub thread_id: String,
	/// `minLength: 1`.
	pub content: String,
	/// `maxLength: 32`.
	#[serde(default, deserialize_with = "de::present")]
	pub color: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub is_pinned: Option<bool>,
}

/// `PATCH /v1/notes/{id}` body.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNoteBody {
	/// `minLength: 1`.
	#[serde(default, deserialize_with = "de::present")]
	pub content: Option<String>,
	/// `maxLength: 32`.
	#[serde(default, deserialize_with = "de::present")]
	pub color: Option<String>,
	#[serde(default, deserialize_with = "de::present")]
	pub is_pinned: Option<bool>,
	/// `t.Number()`: any number (a fraction fails at the `integer` column).
	#[serde(default, deserialize_with = "de::present")]
	pub order: Option<f64>,
}

/// `POST /v1/notes/reorder` body.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReorderNotesBody {
	pub thread_id: String,
	/// `minItems: 1`.
	pub ordered_ids: Vec<String>,
}
