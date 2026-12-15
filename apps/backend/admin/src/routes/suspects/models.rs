//! Request and response bodies of the suspects route
//! (`AdminModel.suspectItem`, `suspectsListResponse`).

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use utoipa::{IntoParams, ToSchema};

use crate::models::{SuspectCategory, SuspectSeverity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StatusFilter {
	/// Not banned / not suspended (default).
	#[default]
	Active,
	Suspended,
	All,
}

impl StatusFilter {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Active => "active",
			Self::Suspended => "suspended",
			Self::All => "all",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TypeFilter {
	#[default]
	All,
	User,
	Organization,
}

impl TypeFilter {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::All => "all",
			Self::User => "user",
			Self::Organization => "organization",
		}
	}
}

/// `GET /v1/suspects` query.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
	/// 1-200, default 50.
	pub limit: Option<i64>,
	/// 0-10000, default 0.
	pub offset: Option<i64>,
	/// Matches name, email, slug, billing email or suspect reason.
	pub q: Option<String>,
	/// `active` (default), `suspended` or `all`.
	#[param(value_type = Option<String>)]
	pub status: Option<StatusFilter>,
	/// `all` (default), `user` or `organization`.
	#[serde(rename = "type")]
	#[param(rename = "type", value_type = Option<String>)]
	pub kind: Option<TypeFilter>,
	#[param(value_type = Option<String>)]
	pub severity: Option<SuspectSeverity>,
	#[param(value_type = Option<String>)]
	pub category: Option<SuspectCategory>,
}

/// One row of the merged user / organization list.
#[derive(Debug, Clone, FromRow)]
pub struct SuspectRow {
	pub kind: String,
	pub id: String,
	pub name: String,
	pub identifier: String,
	pub email: Option<String>,
	pub slug: Option<String>,
	pub is_suspended: bool,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	pub suspect_updated_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub associated_count: i64,
	pub has_associated_name: bool,
	pub associated_name: Option<String>,
}

/// `AdminModel.suspectItem`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuspectItem {
	/// `user` or `organization`.
	#[serde(rename = "type")]
	pub kind: String,
	pub id: String,
	pub name: String,
	pub identifier: String,
	pub email: Option<String>,
	pub slug: Option<String>,
	pub is_suspended: bool,
	pub is_suspect: bool,
	pub suspect_reason: Option<String>,
	pub suspect_severity: Option<String>,
	pub suspect_category: Option<String>,
	#[serde(serialize_with = "crate::models::ts_opt")]
	#[schema(value_type = Option<String>, format = DateTime)]
	pub suspect_updated_at: Option<NaiveDateTime>,
	#[serde(serialize_with = "crate::models::ts")]
	#[schema(value_type = String, format = DateTime)]
	pub created_at: NaiveDateTime,
	pub associated_count: i64,
	/// Users only: their active organization's name.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>)]
	pub associated_name: Option<Option<String>>,
}

impl From<SuspectRow> for SuspectItem {
	fn from(row: SuspectRow) -> Self {
		Self {
			kind: row.kind,
			id: row.id,
			name: row.name,
			identifier: row.identifier,
			email: row.email,
			slug: row.slug,
			is_suspended: row.is_suspended,
			is_suspect: row.is_suspect,
			suspect_reason: row.suspect_reason,
			suspect_severity: row.suspect_severity,
			suspect_category: row.suspect_category,
			suspect_updated_at: row.suspect_updated_at,
			created_at: row.created_at,
			associated_count: row.associated_count,
			associated_name: row.has_associated_name.then_some(row.associated_name),
		}
	}
}

#[derive(Debug, Clone, Serialize, FromRow, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SuspectStats {
	pub total_suspects: i64,
	pub users_count: i64,
	pub orgs_count: i64,
	pub critical_count: i64,
	pub high_count: i64,
}

/// `AdminModel.suspectsListResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuspectsListResponse {
	pub items: Vec<SuspectItem>,
	pub total: i64,
	pub stats: SuspectStats,
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;
	use serde_json::json;

	use super::*;

	fn row(kind: &str, has_name: bool) -> SuspectRow {
		let at = NaiveDate::from_ymd_opt(2026, 1, 2)
			.unwrap()
			.and_hms_opt(3, 4, 5)
			.unwrap();
		SuspectRow {
			kind: kind.into(),
			id: "i".into(),
			name: "n".into(),
			identifier: "x@y.z".into(),
			email: Some("x@y.z".into()),
			slug: None,
			is_suspended: false,
			is_suspect: true,
			suspect_reason: None,
			suspect_severity: Some("high".into()),
			suspect_category: None,
			suspect_updated_at: None,
			created_at: at,
			associated_count: 2,
			has_associated_name: has_name,
			associated_name: None,
		}
	}

	#[test]
	fn users_carry_associated_name_and_orgs_omit_it() {
		let user = serde_json::to_value(SuspectItem::from(row("user", true))).unwrap();
		assert_eq!(
			user,
			json!({
				"type": "user", "id": "i", "name": "n", "identifier": "x@y.z",
				"email": "x@y.z", "slug": null, "isSuspended": false, "isSuspect": true,
				"suspectReason": null, "suspectSeverity": "high", "suspectCategory": null,
				"suspectUpdatedAt": null, "createdAt": "2026-01-02T03:04:05.000Z",
				"associatedCount": 2, "associatedName": null
			})
		);
		let org = serde_json::to_value(SuspectItem::from(row("organization", false))).unwrap();
		assert!(org.get("associatedName").is_none());
	}

	#[test]
	fn query_parses_type_and_filters() {
		let q: ListQuery = crate::extract::parse_query(
			"type=organization&status=all&severity=critical&category=spam&limit=10",
		)
		.unwrap();
		assert_eq!(q.kind, Some(TypeFilter::Organization));
		assert_eq!(q.status, Some(StatusFilter::All));
		assert_eq!(q.severity, Some(SuspectSeverity::Critical));
		assert_eq!(q.category, Some(SuspectCategory::Spam));
		assert!(crate::extract::parse_query::<ListQuery>("type=bot").is_err());
	}
}
