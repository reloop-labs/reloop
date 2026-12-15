//! `GET /v1/nameservers/{domain_id}` (TS: `routes/domain/get-domain-nameserver/*`).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_dns::Lookup;
use reloop_service::{ApiError, ApiResult, auth::AuthSession};

use super::models::DomainNameserversResponse;
use crate::{errors, shared::rows::find_domain, state::AppState};

/// `DOMAIN_GET_DNS_WEBHOOK_EVENT.id`.
pub const DOMAIN_GET_DNS_EVENT: &str = "domain.dns.get";

/// The zone the TS asked for: the last two labels.
pub fn base_domain(domain: &str) -> String {
	let parts: Vec<&str> = domain.split('.').collect();
	if parts.len() > 2 {
		parts[parts.len() - 2..].join(".")
	} else {
		domain.to_string()
	}
}

/// The DNS host behind the first nameserver.
pub fn dns_provider(nameservers: &[String]) -> &'static str {
	let Some(first) = nameservers.first() else {
		return "unknown";
	};
	let ns = first.to_lowercase();
	if ns.contains("cloudflare.com") {
		"cloudflare"
	} else if ns.contains("vercel-dns.com") {
		"vercel"
	} else if ns.contains("godaddy.com") || ns.contains("domaincontrol.com") {
		"godaddy"
	} else {
		"unknown"
	}
}

/// Domain Nameservers
///
/// Returns nameservers for a domain. Session-only — not available with API keys.
#[utoipa::path(
	get,
	path = "/v1/nameservers/{domain_id}",
	tag = "Domains",
	operation_id = "getApiDomainV1NameserversByDomain_id",
	params(("domain_id" = String, Path)),
	responses(
		(status = 200, body = DomainNameserversResponse),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
)]
pub async fn get_domain_nameservers(
	State(state): State<AppState>,
	AuthSession(ctx): AuthSession,
	Path(domain_id): Path<String>,
) -> ApiResult<Json<DomainNameserversResponse>> {
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let Some(found) = find_domain(&state.db, &domain_id, &organization_id)
		.await
		.map_err(ApiError::internal)
		.inspect_err(|_| tracing::error!("Error getting domain nameservers"))?
	else {
		return Err(errors::domain::domain_not_found(&domain_id));
	};

	let (nameservers, provider) = match state.resolver.ns(&base_domain(&found.domain)).await {
		Lookup::Answer(nameservers) => {
			let provider = dns_provider(&nameservers);
			(Some(nameservers), provider)
		}
		_ => {
			tracing::warn!("Unable to resolve nameservers for domain");
			(None, "unknown")
		}
	};

	Ok(Json(DomainNameserversResponse {
		object: "domain_nameservers",
		domain_id: found.id,
		domain: found.domain,
		nameservers,
		dns_provider: Some(provider.into()),
		event: DOMAIN_GET_DNS_EVENT.into(),
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn zones_and_providers() {
		assert_eq!(base_domain("mail.send.example.com"), "example.com");
		assert_eq!(base_domain("example.com"), "example.com");
		assert_eq!(base_domain("localhost"), "localhost");
		let ns = |s: &str| vec![s.to_string()];
		assert_eq!(dns_provider(&ns("Ada.NS.CLOUDFLARE.com")), "cloudflare");
		assert_eq!(dns_provider(&ns("ns1.vercel-dns.com")), "vercel");
		assert_eq!(dns_provider(&ns("ns07.domaincontrol.com")), "godaddy");
		assert_eq!(dns_provider(&ns("ns1.example.net")), "unknown");
		assert_eq!(dns_provider(&[]), "unknown");
	}
}
