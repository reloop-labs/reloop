//! Request and response bodies of the label routes, in the order of the TS
//! schemas (`MailModel.labelItem`).

use reloop_service::{ApiResult, error::ApiFieldError};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::db::LabelRow;
use crate::{de::present, extract::field_error, js::len16, models::iso_naive};

/// `MailModel.labelItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LabelItem {
	pub id: String,
	pub mailbox_id: String,
	pub organization_id: String,
	pub name: String,
	pub color: String,
	pub created_at: String,
	pub updated_at: String,
}

impl From<LabelRow> for LabelItem {
	fn from(l: LabelRow) -> Self {
		Self {
			id: l.id,
			mailbox_id: l.mailbox_id,
			organization_id: l.organization_id,
			name: l.name,
			color: l.color,
			created_at: iso_naive(&l.created_at),
			updated_at: iso_naive(&l.updated_at),
		}
	}
}

/// `GET /v1/labels` query.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListLabelsQuery {
	pub mailbox_id: Option<String>,
}

/// TypeBox `minLength` / `maxLength` (UTF-16 units).
fn check_length(errors: &mut Vec<ApiFieldError>, path: &str, value: &str, min: usize, max: usize) {
	let len = len16(value);
	if len < min {
		errors.push(field_error(
			path,
			format!("Expected string length greater or equal to {min}"),
		));
	} else if len > max {
		errors.push(field_error(
			path,
			format!("Expected string length less or equal to {max}"),
		));
	}
}

fn into_result(errors: Vec<ApiFieldError>) -> ApiResult<()> {
	if errors.is_empty() {
		Ok(())
	} else {
		Err(reloop_service::ApiError::validation("body", errors))
	}
}

/// `POST /v1/labels` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateLabelBody {
	pub mailbox_id: String,
	/// 1 to 100 characters
	pub name: String,
	/// Up to 32 characters
	#[serde(default, deserialize_with = "present")]
	pub color: Option<String>,
}

impl CreateLabelBody {
	pub fn validate(&self) -> ApiResult<()> {
		let mut errors = Vec::new();
		check_length(&mut errors, "/name", &self.name, 1, 100);
		if let Some(color) = &self.color {
			check_length(&mut errors, "/color", color, 0, 32);
		}
		into_result(errors)
	}
}

/// `PATCH /v1/labels/{id}` body.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLabelBody {
	/// 1 to 100 characters
	#[serde(default, deserialize_with = "present")]
	pub name: Option<String>,
	/// Up to 32 characters
	#[serde(default, deserialize_with = "present")]
	pub color: Option<String>,
}

impl UpdateLabelBody {
	pub fn validate(&self) -> ApiResult<()> {
		let mut errors = Vec::new();
		if let Some(name) = &self.name {
			check_length(&mut errors, "/name", name, 1, 100);
		}
		if let Some(color) = &self.color {
			check_length(&mut errors, "/color", color, 0, 32);
		}
		into_result(errors)
	}
}

/// `POST /v1/labels/threads/{threadId}/assign|unassign` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLabelBody {
	pub label_id: String,
}

/// `GET /v1/labels/{id}/threads` 200 schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LabelThreadIds {
	pub thread_ids: Vec<String>,
}

#[cfg(test)]
mod tests {
	use crate::extract::parse_json;

	use super::*;

	#[test]
	fn label_body_lengths_count_utf16() {
		let ok: CreateLabelBody =
			parse_json(br#"{"mailboxId":"mbx_1","name":"Work","color":"blue"}"#).unwrap();
		assert!(ok.validate().is_ok());
		let empty: CreateLabelBody = parse_json(br#"{"mailboxId":"mbx_1","name":""}"#).unwrap();
		assert_eq!(empty.validate().unwrap_err().status.as_u16(), 422);
		let long = CreateLabelBody {
			mailbox_id: "m".into(),
			name: "😀".repeat(51),
			color: Some("c".repeat(33)),
		};
		let error = long.validate().unwrap_err();
		let paths: Vec<_> = error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| e.path)
			.collect();
		assert_eq!(paths, ["/name", "/color"]);
		assert!(parse_json::<UpdateLabelBody>(br#"{"name":null}"#).is_err());
		let none: UpdateLabelBody = parse_json(b"{}").unwrap();
		assert!(none.validate().is_ok());
	}
}
