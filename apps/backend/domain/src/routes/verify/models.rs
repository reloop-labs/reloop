//! Bodies for the verify routes (group `verify`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// `DomainModel.domainStatusResponse`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(example = json!({ "id": "domain_123456789", "status": "verifying" }))]
pub struct DomainStatusResponse {
	/// Unique domain identifier
	pub id: String,
	/// Domain verification status
	#[schema(value_type = String, example = "verifying")]
	pub status: &'static str,
	/// Event ID
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<String>)]
	pub event: Option<&'static str>,
}

/// `POST /v1/verify/{domain_id}/forward-dns` body.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ForwardDnsBody {
	#[schema(format = "email")]
	pub email: String,
}

/// `POST /v1/verify/{domain_id}/forward-dns` (200).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ForwardDnsResponse {
	pub success: bool,
}

/// One record in the `dns_config.requested` payload.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForwardedRecord {
	#[serde(rename = "type")]
	pub record_type: String,
	pub name: String,
	pub value: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub priority: Option<i32>,
	pub ttl: String,
	pub record_type_name: String,
	pub purpose: String,
}
