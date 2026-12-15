//! `POST /v1/verify/{domain_id}` (TS: `routes/domain/verify-dns/verify-dns.{route,controllers}.ts (verifyDNSRecordController), steps/*`).
//! Route limit `route_limit::VERIFY`; audit `audit::VERIFIED`. The work is in
//! [`super::service::verify_dns_record`], which the SMTP provider delete also calls.

use axum::{
	extract::{Path, State},
	http::StatusCode,
	response::Response,
};
use reloop_service::auth::Auth;

use super::{models::DomainStatusResponse, service::verify_dns_record};
use crate::{
	audit::{self, RequestInfo},
	route_limit,
	state::AppState,
};

/// Verify Domain
///
/// Verifies DNS records for a domain to check if they are properly configured
#[utoipa::path(
	post,
	path = "/v1/verify/{domain_id}",
	tag = "Domains",
	operation_id = "postApiDomainV1VerifyByDomain_id",
	params(("domain_id" = String, Path)),
	responses(
		(status = 200, body = DomainStatusResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn verify_domain(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(domain_id): Path<String>,
) -> Response {
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	audit::respond_limited(
		&state,
		&ctx,
		&request,
		None,
		&audit::VERIFIED,
		StatusCode::OK,
		&route_limit::VERIFY,
		verify_dns_record(&state, &domain_id, &organization_id),
	)
	.await
}
