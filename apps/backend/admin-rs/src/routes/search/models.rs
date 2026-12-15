//! Request and response types of the search route (`AdminModel.searchResponse`).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
	/// Matched case-insensitively against user email and name, organization
	/// name and slug, and domain name. Blank returns empty lists.
	pub q: Option<String>,
	/// Results per kind, 1 to 20 (default 8).
	pub limit: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct SearchUserItem {
	pub id: String,
	pub name: String,
	pub email: String,
	pub role: String,
	pub banned: bool,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct SearchOrganizationItem {
	pub id: String,
	pub name: String,
	pub slug: String,
	pub status: String,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SearchDomainItem {
	pub id: String,
	pub domain: String,
	pub status: String,
	pub organization_id: String,
	pub organization_name: String,
}

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct SearchResponse {
	pub users: Vec<SearchUserItem>,
	pub organizations: Vec<SearchOrganizationItem>,
	pub domains: Vec<SearchDomainItem>,
}
