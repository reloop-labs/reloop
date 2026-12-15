//! `POST /v1/verify/{domain_id}/forward-dns` (TS: `routes/domain/verify-dns/verify-dns.{route,controllers}.ts (forwardDNSController)`).
//! Route limit `route_limit::VERIFY` (shared bucket); audit `audit::FORWARDED`.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::AuthSession, bus::events};
use serde_json::json;

use super::{
	models::{ForwardDnsBody, ForwardDnsResponse, ForwardedRecord},
	service::fetch_domain_step1,
};
use crate::{
	audit::{self, RequestInfo},
	extract::{AuditedJson, clean_to_schema, field_error, is_email_format},
	route_limit,
	state::AppState,
};

/// Forward DNS Records
///
/// Forwards DNS configuration records of a domain to an email address. Session-only — not available with API keys.
#[utoipa::path(
	post,
	path = "/v1/verify/{domain_id}/forward-dns",
	tag = "Domains",
	operation_id = "postApiDomainV1VerifyByDomain_idForward-dns",
	params(("domain_id" = String, Path)),
	request_body = ForwardDnsBody,
	responses(
		(status = 200, body = ForwardDnsResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
)]
pub async fn forward_dns(
	State(state): State<AppState>,
	AuthSession(ctx): AuthSession,
	request: RequestInfo,
	Path(domain_id): Path<String>,
	AuditedJson(body, raw): AuditedJson<ForwardDnsBody>,
) -> Response {
	// TypeBox validates the body before the route's hooks run.
	if !is_email_format(&body.email) {
		return ApiError::validation(
			"body",
			vec![field_error(
				"/email",
				"Expected string to match 'email' format",
			)],
		)
		.into_response();
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	audit::respond_limited(
		&state,
		&ctx,
		&request,
		Some(&clean_to_schema(&raw, &["email"])),
		&audit::FORWARDED,
		StatusCode::OK,
		&route_limit::VERIFY,
		forward_dns_controller(&state, &domain_id, &body.email, &organization_id),
	)
	.await
}

/// `forwardDNSController`.
async fn forward_dns_controller(
	state: &AppState,
	domain_id: &str,
	email: &str,
	organization_id: &str,
) -> ApiResult<ForwardDnsResponse> {
	let result = async {
		let domain_with_records = fetch_domain_step1(state, domain_id, organization_id).await?;

		let records: Vec<ForwardedRecord> = domain_with_records
			.dns_records
			.iter()
			.map(|r| ForwardedRecord {
				record_type: r.record_type.clone(),
				name: r.name.clone(),
				value: r.value.clone(),
				priority: r.priority,
				ttl: r.ttl.clone(),
				record_type_name: r.record_type_name.clone(),
				purpose: r.purpose.clone(),
			})
			.collect();

		let domain_name = &domain_with_records.domain.domain;
		state
			.bus
			.publish(
				events::DNS_CONFIG_REQUESTED,
				&json!({
					"email": email,
					"domain": domain_name,
					"records": records,
				}),
			)
			.await
			.map_err(|e| ApiError::internal(format!("{e:#}")))?;

		tracing::debug!("Forwarded DNS configuration for {domain_name} to {email}");
		Ok(ForwardDnsResponse { success: true })
	}
	.await;
	if result.is_err() {
		tracing::error!("Error forwarding DNS configuration");
	}
	result
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn email_format_matches_typebox() {
		for ok in ["a@b.co", "First.Last+tag@Example.COM", "x@sub.example.io"] {
			assert!(is_email_format(ok), "{ok}");
		}
		for bad in [
			"",
			"a",
			"a@",
			"@b.co",
			"a@b",
			"a..b@c.co",
			"a b@c.co",
			"a@-b.co",
		] {
			assert!(!is_email_format(bad), "{bad}");
		}
	}
}
