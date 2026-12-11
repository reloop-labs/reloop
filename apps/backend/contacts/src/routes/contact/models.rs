//! Contact rows and response bodies. Field names and order follow the
//! TypeBox schemas the TS routes answered with.

use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;

use super::{
	consent::suppression_source,
	shared::{iso, iso_opt},
};

/// Every column of `contact`, enums as text.
pub const CONTACT_COLUMNS: &str = "id, email, status::text AS status, organization_id, user_id, \
	first_name, last_name, suppression_reason::text AS suppression_reason, suppressed_at, \
	suppression_note, unsuppressed_at, created_at, updated_at, deleted_at";

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ContactRow {
	pub id: String,
	pub email: String,
	pub status: String,
	pub organization_id: String,
	pub user_id: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub suppression_reason: Option<String>,
	pub suppressed_at: Option<NaiveDateTime>,
	pub suppression_note: Option<String>,
	pub unsuppressed_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub deleted_at: Option<NaiveDateTime>,
}

/// The raw drizzle row as JSON (`Add Contact Channel` returned it as is).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactRowJson {
	pub id: String,
	pub email: String,
	pub status: String,
	pub organization_id: String,
	pub user_id: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub suppression_reason: Option<String>,
	pub suppressed_at: Option<String>,
	pub suppression_note: Option<String>,
	pub unsuppressed_at: Option<String>,
	pub created_at: String,
	pub updated_at: String,
	pub deleted_at: Option<String>,
}

impl From<&ContactRow> for ContactRowJson {
	fn from(row: &ContactRow) -> Self {
		Self {
			id: row.id.clone(),
			email: row.email.clone(),
			status: row.status.clone(),
			organization_id: row.organization_id.clone(),
			user_id: row.user_id.clone(),
			first_name: row.first_name.clone(),
			last_name: row.last_name.clone(),
			suppression_reason: row.suppression_reason.clone(),
			suppressed_at: iso_opt(&row.suppressed_at),
			suppression_note: row.suppression_note.clone(),
			unsuppressed_at: iso_opt(&row.unsuppressed_at),
			created_at: iso(&row.created_at),
			updated_at: iso(&row.updated_at),
			deleted_at: iso_opt(&row.deleted_at),
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct GroupRef {
	pub id: String,
	pub name: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ChannelRef {
	pub id: String,
	pub name: String,
	/// `opt_in` (enrolled) or `opt_out` (unenrolled).
	pub subscription: &'static str,
}

/// `enrolled` → `opt_in`, anything else → `opt_out`.
pub fn subscription_of(status: &str) -> &'static str {
	if status == "enrolled" {
		"opt_in"
	} else {
		"opt_out"
	}
}

/// A contact (`contactBaseResponse`, plus `event` on mutations).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactResponse {
	/// Always `contact`.
	pub object: &'static str,
	pub id: String,
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	/// `subscribed`, `unsubscribed` or `blocked`.
	pub status: String,
	#[schema(value_type = Object)]
	pub properties: Map<String, Value>,
	pub groups: Vec<GroupRef>,
	pub channels: Vec<ChannelRef>,
	/// `hard_bounce`, `spam_complaint`, `mailbox_full` or null.
	pub suppression_reason: Option<String>,
	pub suppressed_at: Option<String>,
	/// `system`, `manual` or null. Not returned by Create Contact.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>)]
	pub suppression_source: Option<Option<&'static str>>,
	/// Not returned by Create Contact.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>)]
	pub suppression_note: Option<Option<String>>,
	pub created_at: String,
	pub updated_at: String,
	/// Event id, on mutations only.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub event: Option<&'static str>,
}

impl ContactResponse {
	/// The base response with `suppressionSource` and `suppressionNote`.
	pub fn from_row(
		row: &ContactRow,
		properties: Map<String, Value>,
		groups: Vec<GroupRef>,
		channels: Vec<ChannelRef>,
	) -> Self {
		Self {
			object: "contact",
			id: row.id.clone(),
			email: row.email.clone(),
			first_name: row.first_name.clone(),
			last_name: row.last_name.clone(),
			status: row.status.clone(),
			properties,
			groups,
			channels,
			suppression_reason: row.suppression_reason.clone(),
			suppressed_at: iso_opt(&row.suppressed_at),
			suppression_source: Some(suppression_source(
				&row.status,
				row.suppression_reason.as_deref(),
			)),
			suppression_note: Some(row.suppression_note.clone()),
			created_at: iso(&row.created_at),
			updated_at: iso(&row.updated_at),
			event: None,
		}
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContactListResponse {
	pub object: &'static str,
	pub contacts: Vec<ContactResponse>,
	/// Contacts matching `search`, `status` and `suppressed`.
	pub total: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub total_contacts: i64,
	pub subscribed_contacts: i64,
	pub unsubscribed_contacts: i64,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteContactResponse {
	pub success: bool,
	pub object: &'static str,
	pub id: String,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionActivityResponse {
	pub object: &'static str,
	pub days: i64,
	pub dates: Vec<String>,
	pub subscribed: Vec<i64>,
	pub unsubscribed: Vec<i64>,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AddContactToChannelResponse {
	/// The contact row as stored.
	pub contact: ContactRowJson,
	pub subscription_id: String,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateContactChannelResponse {
	pub success: bool,
	pub id: String,
	/// `enrolled` or `unenrolled`.
	pub status: &'static str,
	pub channel_id: String,
	pub channel_name: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub subscription: Option<&'static str>,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupMembershipResponse {
	pub success: bool,
	pub object: &'static str,
	pub id: String,
	pub group_id: String,
	pub group_name: Option<String>,
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuppressionResponse {
	pub object: &'static str,
	pub contact_id: String,
	pub email: String,
	pub suppression_source: &'static str,
	pub suppression_note: String,
	pub suppressed_at: String,
}

/// `{organizationId, contactId, email, firstName, lastName, status}`.
pub fn lifecycle(
	organization_id: &str,
	id: &str,
	email: &str,
	first_name: &Option<String>,
	last_name: &Option<String>,
	status: &str,
) -> super::shared::LifecyclePayload {
	super::shared::LifecyclePayload {
		organization_id: organization_id.to_string(),
		contact_id: id.to_string(),
		email: email.to_string(),
		first_name: first_name.clone(),
		last_name: last_name.clone(),
		status: status.to_string(),
	}
}

impl ContactRow {
	pub fn lifecycle(&self, organization_id: &str) -> super::shared::LifecyclePayload {
		lifecycle(
			organization_id,
			&self.id,
			&self.email,
			&self.first_name,
			&self.last_name,
			&self.status,
		)
	}
}
