//! `dns-lookup`: records of a name or the PTR of an IP, the DNS host, and
//! SPF / DMARC / MX diagnostics (`routes/tools/dns-lookup`).
//!
//! Route contract: STANDARD tier, 16 KB body, `{domain ≤255, recordType?}`,
//! no cache and no budget (at most 9 lookups per request). A/AAAA answers
//! that are not public addresses are dropped by the shared resolver.

pub mod providers;
pub mod service;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use axum::{
	Json,
	body::Bytes,
	extract::{
		Query, State,
		rejection::{BytesRejection, QueryRejection},
	},
};
use reloop_service::{ApiError, ApiResult, error::ApiErrorBody};
use serde::Deserialize;
use utoipa::ToSchema;

use self::service::{DnsLookupResult, LookupDns, PublicLookup, RECORD_TYPES, perform_dns_lookup};
use crate::{
	routes::tools::auth_checker::{
		input::{StringRule, body_strings, query_strings},
		js,
	},
	state::AppState,
};

const RULES: [StringRule; 2] = [
	StringRule::required("domain", 1, 255),
	StringRule::literal("recordType", &RECORD_TYPES),
];

/// `POST /v1/dns-lookup` body (`dnsLookupBody`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct DnsLookupBody {
	/// Domain name, hostname, IP address, or query with prefix (e.g. ohraya.com, a:ohraya.com, mx:ohraya.com).
	#[schema(min_length = 1, max_length = 255, example = "mx:google.com")]
	pub domain: String,
	#[schema(example = "MX")]
	pub record_type: Option<String>,
}

/// `dnsLookupController` + `performDnsLookup`.
pub(crate) async fn controller<D: LookupDns>(
	dns: &D,
	domain: &str,
	record_type: Option<&str>,
) -> ApiResult<DnsLookupResult> {
	if js::trim(domain).is_empty() {
		// The TS controller threw a plain Error here, which the platform
		// error handler turned into a generic 500.
		return Err(ApiError::internal(
			"dns-lookup: Domain name, IP address, or query prefix is required.",
		));
	}
	Ok(perform_dns_lookup(dns, domain, record_type).await)
}

async fn run(
	state: &AppState,
	domain: Option<String>,
	record_type: Option<String>,
) -> ApiResult<Json<DnsLookupResult>> {
	let dns = PublicLookup::new(&state.dns);
	let result = controller(
		&dns,
		domain.as_deref().unwrap_or_default(),
		record_type.as_deref(),
	)
	.await?;
	tracing::info!(
		domain = %result.domain,
		record_type = %result.record_type,
		records_found = result.records.len(),
		provider = result.provider.as_ref().map_or("unknown", |p| p.name.as_str()),
		response_time_ms = result.response_time_ms,
		"Resolved DNS records"
	);
	Ok(Json(result))
}

/// DNS lookup
///
/// Performs comprehensive DNS queries (A, AAAA, MX, TXT, CNAME, NS, SOA, CAA, PTR, SRV), detects authoritative nameserver hosting providers (e.g. Cloudflare, AWS Route 53), and runs automated SPF/DMARC email health checks. Public and rate-limited per IP. Nothing is stored.
#[utoipa::path(post, path = "/v1/dns-lookup", tag = "Tools",
	request_body = DnsLookupBody,
	responses(
		(status = 200, description = "Records and diagnostics", body = DnsLookupResult),
		(status = 422, description = "Body does not match the schema", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<DnsLookupResult>> {
	let mut fields = body_strings(body, &RULES)?.into_iter();
	let (domain, record_type) = (fields.next().flatten(), fields.next().flatten());
	run(&state, domain, record_type).await
}

/// `GET /v1/dns-lookup` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<DnsLookupResult>> {
	let mut fields = query_strings(query, &RULES)?.into_iter();
	let (domain, record_type) = (fields.next().flatten(), fields.next().flatten());
	run(&state, domain, record_type).await
}
