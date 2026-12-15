//! Request and response bodies of the mailbox routes, in the order of the
//! TS route schemas (Elysia normalized responses to them; see
//! `crate::models`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::db::MailboxRecord;
use crate::{de::present, models::iso_naive};

/// `POST /v1/mailboxes/create` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateMailboxBody {
	/// Associated verified Domain ID
	pub domain_id: String,
	/// Full email address for the mailbox
	pub email: String,
	/// Storage quota, defaults to 5 GB
	#[serde(default, deserialize_with = "present")]
	pub quota: Option<String>,
	/// Friendly name of the mailbox sender
	#[serde(default, deserialize_with = "present")]
	pub display_name: Option<String>,
}

/// `PATCH /v1/mailboxes/{id}` `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MailboxStatusInput {
	Active,
	Disabled,
}

impl MailboxStatusInput {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Disabled => "disabled",
		}
	}
}

/// `PATCH /v1/mailboxes/{id}` body.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMailboxBody {
	/// Friendly name of the mailbox sender
	#[serde(default, deserialize_with = "present")]
	pub display_name: Option<String>,
	/// Mailbox status
	#[serde(default, deserialize_with = "present")]
	pub status: Option<MailboxStatusInput>,
	/// Storage quota limit
	#[serde(default, deserialize_with = "present")]
	pub quota: Option<String>,
}

/// `PUT /v1/mailboxes/selected` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SaveSelectedMailboxBody {
	/// Selected mailbox ID
	pub mailbox_id: String,
	/// Selected folder, e.g. inbox, starred
	#[serde(default, deserialize_with = "present")]
	pub folder: Option<String>,
}

/// `MailModel.createMailboxResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CreateMailboxResponse {
	pub id: String,
	pub email: String,
	pub status: String,
}

/// `MailModel.mailboxListResponse` item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxListItem {
	pub id: String,
	pub email: String,
	pub quota: String,
	pub status: String,
	pub display_name: Option<String>,
	pub created_at: String,
}

impl From<MailboxRecord> for MailboxListItem {
	fn from(m: MailboxRecord) -> Self {
		Self {
			id: m.id,
			email: m.email,
			quota: m.quota,
			status: m.status,
			display_name: m.display_name,
			created_at: iso_naive(&m.created_at),
		}
	}
}

/// `MailModel.mailboxDetailResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MailboxDetail {
	pub id: String,
	pub email: String,
	pub quota: String,
	pub status: String,
	pub display_name: Option<String>,
	pub domain_id: String,
	pub created_at: String,
	pub updated_at: String,
}

impl From<MailboxRecord> for MailboxDetail {
	fn from(m: MailboxRecord) -> Self {
		Self {
			id: m.id,
			email: m.email,
			quota: m.quota,
			status: m.status,
			display_name: m.display_name,
			domain_id: m.domain_id,
			created_at: iso_naive(&m.created_at),
			updated_at: iso_naive(&m.updated_at),
		}
	}
}

/// `MailModel.selectedMailboxResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectedMailbox {
	pub mailbox_id: Option<String>,
	pub folder: Option<String>,
}

impl SelectedMailbox {
	/// `{ mailboxId: null, folder: null }`.
	pub fn none() -> Self {
		Self {
			mailbox_id: None,
			folder: None,
		}
	}
}

#[cfg(test)]
mod tests {
	use crate::extract::parse_json;

	use super::*;

	#[test]
	fn optional_fields_reject_null_like_typebox() {
		let body: UpdateMailboxBody = parse_json(br#"{"status":"disabled"}"#).unwrap();
		assert_eq!(body.status, Some(MailboxStatusInput::Disabled));
		assert_eq!(body.display_name, None);
		let error = parse_json::<UpdateMailboxBody>(br#"{"displayName":null}"#).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
		assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/displayName");
		let error = parse_json::<UpdateMailboxBody>(br#"{"status":"suspended"}"#).unwrap_err();
		assert_eq!(error.status.as_u16(), 422);
	}

	#[test]
	fn responses_keep_schema_order() {
		let body = SelectedMailbox::none();
		assert_eq!(
			serde_json::to_string(&body).unwrap(),
			r#"{"mailboxId":null,"folder":null}"#
		);
		let created = CreateMailboxResponse {
			id: "mbx_1".into(),
			email: "a@b.test".into(),
			status: "active".into(),
		};
		assert_eq!(
			serde_json::to_string(&created).unwrap(),
			r#"{"id":"mbx_1","email":"a@b.test","status":"active"}"#
		);
	}
}

/// `mailbox.created` / `mailbox.deleted` payload, in the TS key order.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxEvent<'a> {
	pub mailbox_id: &'a str,
	pub organization_id: &'a str,
	pub email: &'a str,
}
