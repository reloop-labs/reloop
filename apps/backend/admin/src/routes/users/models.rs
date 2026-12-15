//! Request and response types of the users routes
//! (`AdminModel.adminUsersResponse`, `userDetail`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

/// `sortDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SortDirection {
	Asc,
	#[default]
	Desc,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ListUsersQuery {
	pub limit: Option<i64>,
	pub offset: Option<i64>,
	/// Case-insensitive substring of the email or name.
	pub q: Option<String>,
	/// `name` searches names only; anything else, email and name.
	pub search_field: Option<String>,
	/// `user`, `super-admin` or `all`.
	pub role: Option<String>,
	/// `suspect`, `banned` or `active` (ignored when `isSuspect` is set).
	pub status: Option<String>,
	pub is_suspect: Option<bool>,
	/// `email`, `name` or `createdAt` (default).
	pub sort_by: Option<String>,
	#[param(value_type = Option<String>)]
	pub sort_direction: Option<SortDirection>,
}

/// A `user` row as the list shows it.
#[derive(Debug, Clone, FromRow)]
pub struct UserListRow {
	pub id: String,
	pub name: String,
	pub email: String,
	pub image: Option<String>,
	pub role: String,
	pub banned: Option<bool>,
	pub ban_reason: Option<String>,
	pub email_verified: bool,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	pub suspect_updated_at: Option<NaiveDateTime>,
	pub active_organization_id: Option<String>,
}

/// `AdminModel.adminUserItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdminUserItem {
	pub id: String,
	pub name: String,
	pub email: String,
	pub image: Option<String>,
	pub role: String,
	pub banned: bool,
	pub ban_reason: Option<String>,
	pub email_verified: bool,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suspect_updated_at: Option<NaiveDateTime>,
	pub organization_count: i64,
	pub active_org_name: Option<String>,
}

/// `AdminModel.adminUsersResponse`.
#[derive(Debug, Serialize, ToSchema)]
pub struct AdminUsersResponse {
	pub items: Vec<AdminUserItem>,
	pub total: i64,
}

/// A full `user` row.
#[derive(Debug, Clone, FromRow)]
pub struct UserRow {
	pub id: String,
	pub name: String,
	pub email: String,
	pub image: Option<String>,
	pub role: String,
	pub banned: Option<bool>,
	pub ban_reason: Option<String>,
	pub ban_expires: Option<NaiveDateTime>,
	pub email_verified: bool,
	pub active_organization_id: Option<String>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	pub suspect_updated_at: Option<NaiveDateTime>,
}

/// One membership with its organization, credits and plan.
#[derive(Debug, Clone, FromRow)]
pub struct MembershipRow {
	pub member_id: String,
	pub role: String,
	pub joined_at: NaiveDateTime,
	pub organization_id: String,
	pub organization_name: String,
	pub organization_slug: String,
	pub organization_status: String,
	pub billing_email: Option<String>,
	pub credits_remaining: Option<i32>,
	pub credits_used: Option<i32>,
	pub monthly_credits: Option<i32>,
	pub prepaid_credits: Option<i32>,
	pub prepaid_expires_at: Option<NaiveDateTime>,
	pub plan_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserOrganization {
	pub member_id: String,
	pub role: String,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub joined_at: NaiveDateTime,
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
	pub billing_email: Option<String>,
	pub domain_count: i64,
	pub credits_remaining: Option<i32>,
	pub credits_used: Option<i32>,
	pub monthly_credits: Option<i32>,
	pub prepaid_credits: Option<i32>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub prepaid_expires_at: Option<NaiveDateTime>,
	pub plan_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserApiKey {
	pub id: String,
	pub name: Option<String>,
	pub prefix: Option<String>,
	pub start: Option<String>,
	pub enabled: bool,
	pub organization_id: String,
	pub organization_name: String,
	pub request_count: i32,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub last_request: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub expires_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserSupportConversation {
	pub id: String,
	pub status: String,
	pub organization_id: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub last_message_at: NaiveDateTime,
	pub last_message_preview: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
}

/// `AdminModel.userDetail`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserDetail {
	pub id: String,
	pub name: String,
	pub email: String,
	pub image: Option<String>,
	pub role: String,
	pub banned: bool,
	pub ban_reason: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub ban_expires: Option<NaiveDateTime>,
	pub email_verified: bool,
	pub active_organization_id: Option<String>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub updated_at: NaiveDateTime,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suspect_updated_at: Option<NaiveDateTime>,
	pub organizations: Vec<UserOrganization>,
	pub api_keys: Vec<UserApiKey>,
	pub support_conversations: Vec<UserSupportConversation>,
}
