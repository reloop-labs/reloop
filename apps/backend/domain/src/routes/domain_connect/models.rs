//! Bodies for Domain Connect (group `verify`).

use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// The DNS provider from its Domain Connect settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DcProvider {
	pub id: String,
	pub name: String,
	pub display_name: String,
}

/// `GET /v1/domain-connect/discover/{domain_id}` (200).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverResponse {
	pub supported: bool,
	pub template_supported: bool,
	/// `null` when the provider does not support Domain Connect.
	pub provider: Option<DcProvider>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub error: Option<String>,
}

/// `GET /v1/domain-connect/apply-url/{domain_id}` query.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ApplyUrlQuery {
	pub group_ids: Option<String>,
}

/// `GET /v1/domain-connect/apply-url/{domain_id}` (200).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApplyUrlResponse {
	pub apply_url: String,
	pub provider: DcProvider,
}

/// `GET /v1/domain-connect/callback` query.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CallbackQuery {
	pub state: Option<String>,
	pub error: Option<String>,
	pub error_description: Option<String>,
}
