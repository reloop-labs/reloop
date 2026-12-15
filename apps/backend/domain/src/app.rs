//! The route table and the OpenAPI document. `AppState` is in `state.rs`.
//!
//! Hidden TS routes (`detail.hide`) are routed but not in [`ApiDoc`].

use std::sync::LazyLock;

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, post},
};
use reloop_service::openapi::ApiKeySecurity;
use serde_json::Value;
use utoipa::OpenApi;

use crate::{routes, state::AppState};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/domain";

/// Bun's default `maxRequestBodySize` (128 MiB), which the TS service ran
/// with; axum's own default (2 MB) would refuse KumoMTA's log-incoming and
/// store-raw calls for any message over 2 MB.
pub const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Paths whose callers are one trusted relay for many customers (KumoMTA's
/// SMTP AUTH, Dovecot's IMAP login): only the per-credential rate-limit
/// bucket applies (`perIpExemptPaths`).
pub const PER_IP_EXEMPT_PATHS: [&str; 2] = ["/api/domain/v1/smtp-auth", "/api/domain/v1/imap-auth"];

#[derive(OpenApi)]
#[openapi(
	info(title = "Domain Service", description = "Development documentation"),
	paths(
		routes::domains::create::create_domain,
		routes::domains::list::list_domains,
		routes::sending_ips::list::list_sending_ips,
		routes::smtp_providers::list::list_smtp_providers,
		routes::smtp_providers::create::create_smtp_provider,
		routes::smtp_providers::send_test::send_test_email,
		routes::smtp_providers::test::test_smtp_provider,
		routes::smtp_providers::update::update_smtp_provider,
		routes::smtp_providers::delete::delete_smtp_provider,
		routes::domains::nameservers::get_domain_nameservers,
		routes::verify::verify_dns::verify_domain,
		routes::verify::forward_dns::forward_dns,
		routes::domain_connect::discover::discover,
		routes::domain_connect::apply_url::apply_url,
		routes::domain_connect::callback::callback,
		routes::domains::get::get_domain,
		routes::domains::update::update_domain,
		routes::domains::delete::delete_domain,
	),
	modifiers(&ApiKeySecurity),
	tags(
		(name = "Domains"),
		(name = "Sending IPs"),
		(name = "SMTP Providers"),
		(name = "Domain Connect")
	)
)]
struct ApiDoc;

/// `x-codeSamples` per operation id, generated from `@reloop/code-samples`
/// by `scripts/export-assets.ts`.
static CODE_SAMPLES: LazyLock<serde_json::Map<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("../assets/code-samples.json"))
		.expect("assets/code-samples.json is a JSON object")
});

/// The OpenAPI document, with paths under [`PREFIX`] and code samples.
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, mut item)| {
			for operation in [
				&mut item.get,
				&mut item.post,
				&mut item.patch,
				&mut item.delete,
			]
			.into_iter()
			.flatten()
			{
				if let Some(samples) = operation
					.operation_id
					.as_deref()
					.and_then(|id| CODE_SAMPLES.get(id))
				{
					operation
						.extensions
						.get_or_insert_with(Default::default)
						.insert("x-codeSamples".to_string(), samples.clone());
				}
			}
			(format!("{PREFIX}{path}"), item)
		})
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`]. axum matches static segments before
/// `{domain_id}`, as the TS registration order did.
pub fn router() -> Router<AppState> {
	use routes::{
		caddy, domain_connect, domains, landing, mta, sending_ips, smtp_providers, verify,
	};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		// Domains (routes/domains/*).
		.route("/v1/create", post(domains::create::create_domain))
		.route("/v1/list", get(domains::list::list_domains))
		.route(
			"/v1/nameservers/{domain_id}",
			get(domains::nameservers::get_domain_nameservers),
		)
		.route(
			"/v1/{domain_id}",
			get(domains::get::get_domain)
				.patch(domains::update::update_domain)
				.delete(domains::delete::delete_domain),
		)
		// Sending IPs (routes/sending_ips/*).
		.route("/v1/sending-ips", get(sending_ips::list::list_sending_ips))
		// SMTP providers (routes/smtp_providers/*).
		.route(
			"/v1/smtp-providers",
			get(smtp_providers::list::list_smtp_providers)
				.post(smtp_providers::create::create_smtp_provider),
		)
		.route(
			"/v1/smtp-providers/test-send",
			post(smtp_providers::send_test::send_test_email),
		)
		.route(
			"/v1/smtp-providers/{provider_id}/test",
			post(smtp_providers::test::test_smtp_provider),
		)
		.route(
			"/v1/smtp-providers/{provider_id}",
			axum::routing::patch(smtp_providers::update::update_smtp_provider)
				.delete(smtp_providers::delete::delete_smtp_provider),
		)
		.route(
			"/v1/smtp-relay",
			post(smtp_providers::smtp_relay::get_smtp_relay),
		)
		// Verification (routes/verify/*).
		.route(
			"/v1/verify/{domain_id}",
			post(verify::verify_dns::verify_domain),
		)
		.route(
			"/v1/verify/{domain_id}/forward-dns",
			post(verify::forward_dns::forward_dns),
		)
		// Domain Connect (routes/domain_connect/*).
		.route(
			"/v1/domain-connect/discover/{domain_id}",
			get(domain_connect::discover::discover),
		)
		.route(
			"/v1/domain-connect/apply-url/{domain_id}",
			get(domain_connect::apply_url::apply_url),
		)
		.route(
			"/v1/domain-connect/callback",
			get(domain_connect::callback::callback),
		)
		// Caddy on-demand TLS (routes/caddy/*).
		.route("/v1/caddy/ask", get(caddy::ask::caddy_ask))
		// KumoMTA / Dovecot (routes/mta/*).
		.route("/v1/verify", post(mta::verify::verify_sender))
		.route("/v1/smtp-auth", post(mta::smtp_auth::smtp_auth))
		.route("/v1/imap-auth", post(mta::imap_auth::imap_auth))
		.route("/v1/dkim-key", post(mta::dkim_key::get_dkim_key))
		.route("/v1/log-incoming", post(mta::log_incoming::log_incoming))
		.route("/v1/store-raw", post(mta::store_raw::store_raw))
		.route(
			"/v1/check-recipient",
			post(mta::check_recipient::check_recipient),
		)
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
		.layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every public TS operation: method, path, operationId, summary and
	/// description (from the TS service's `/openapi/json`).
	const OPERATIONS: [(&str, &str, &str, &str, &str); 18] = [
		(
			"post",
			"/api/domain/v1/create",
			"postApiDomainV1Create",
			"Create Domain",
			"Creates a new domain",
		),
		(
			"get",
			"/api/domain/v1/list",
			"getApiDomainV1List",
			"List domains",
			"Retrieves a paginated list of domains with optional filters",
		),
		(
			"get",
			"/api/domain/v1/sending-ips",
			"getApiDomainV1Sending-ips",
			"List dedicated sending IPs",
			"Returns dedicated sending IPs assigned to the active organization, including per-provider warmup progress.",
		),
		(
			"get",
			"/api/domain/v1/smtp-providers",
			"getApiDomainV1Smtp-providers",
			"List SMTP providers",
			"Returns the organization's bring-your-own SMTP relays. Passwords are never returned.",
		),
		(
			"post",
			"/api/domain/v1/smtp-providers",
			"postApiDomainV1Smtp-providers",
			"Create SMTP provider",
			"Stores a bring-your-own SMTP relay and sets up `domain` to send through it in one step: the domain is created (or reused) automatically and the connection is tested immediately. The domain needs no Reloop sending DNS records, only the ownership TXT record (returned in its DNS records) to prove you control it; it stays `pending` until that record verifies.",
		),
		(
			"post",
			"/api/domain/v1/smtp-providers/test-send",
			"postApiDomainV1Smtp-providersTest-send",
			"Send a test email",
			"Sends a real test email through SMTP credentials without saving them, so you can confirm the server accepts your login and From address. `ok: false` carries the server's error.",
		),
		(
			"post",
			"/api/domain/v1/smtp-providers/{provider_id}/test",
			"postApiDomainV1Smtp-providersByProvider_idTest",
			"Test SMTP provider",
			"Connects to the relay, negotiates STARTTLS and authenticates. Pass `to` to also deliver a real test email (from `from`, default hello@ the first sending domain).",
		),
		(
			"patch",
			"/api/domain/v1/smtp-providers/{provider_id}",
			"patchApiDomainV1Smtp-providersByProvider_id",
			"Update SMTP provider",
			"Updates a relay. Omit `password` to keep the stored one. Connection changes reset status to unverified.",
		),
		(
			"delete",
			"/api/domain/v1/smtp-providers/{provider_id}",
			"deleteApiDomainV1Smtp-providersByProvider_id",
			"Delete SMTP provider",
			"Deletes a relay. Domains created only for it are removed; domains with Reloop DNS go back to sending through Reloop.",
		),
		(
			"get",
			"/api/domain/v1/nameservers/{domain_id}",
			"getApiDomainV1NameserversByDomain_id",
			"Domain Nameservers",
			"Returns nameservers for a domain. Session-only — not available with API keys.",
		),
		(
			"post",
			"/api/domain/v1/verify/{domain_id}",
			"postApiDomainV1VerifyByDomain_id",
			"Verify Domain",
			"Verifies DNS records for a domain to check if they are properly configured",
		),
		(
			"post",
			"/api/domain/v1/verify/{domain_id}/forward-dns",
			"postApiDomainV1VerifyByDomain_idForward-dns",
			"Forward DNS Records",
			"Forwards DNS configuration records of a domain to an email address. Session-only — not available with API keys.",
		),
		(
			"get",
			"/api/domain/v1/domain-connect/discover/{domain_id}",
			"getApiDomainV1Domain-connectDiscoverByDomain_id",
			"Discover Domain Connect Support",
			"Checks if the domain's DNS provider supports Domain Connect and has onboarded the Reloop template",
		),
		(
			"get",
			"/api/domain/v1/domain-connect/apply-url/{domain_id}",
			"getApiDomainV1Domain-connectApply-urlByDomain_id",
			"Get Domain Connect Apply URL",
			"Builds a signed Domain Connect apply URL that redirects the user to their DNS provider's consent page",
		),
		(
			"get",
			"/api/domain/v1/domain-connect/callback",
			"getApiDomainV1Domain-connectCallback",
			"Domain Connect Callback",
			"Handles the redirect from the DNS provider after the user approves or denies DNS record changes",
		),
		(
			"get",
			"/api/domain/v1/{domain_id}",
			"getApiDomainV1ByDomain_id",
			"Retrieve Domain",
			"Retrieves a domain by its ID",
		),
		(
			"patch",
			"/api/domain/v1/{domain_id}",
			"patchApiDomainV1ByDomain_id",
			"Update domain",
			"Updates a domain",
		),
		(
			"delete",
			"/api/domain/v1/{domain_id}",
			"deleteApiDomainV1ByDomain_id",
			"Delete Domain",
			"Deletes a domain and all its associated data",
		),
	];

	#[test]
	fn openapi_has_every_public_route_with_elysia_operation_ids() {
		let spec = serde_json::to_value(openapi()).unwrap();
		let paths = spec["paths"].as_object().unwrap();
		let count: usize = paths
			.values()
			.map(|item| item.as_object().unwrap().len())
			.sum();
		assert_eq!(count, OPERATIONS.len(), "{:?}", paths.keys());
		for (method, path, id, summary, description) in OPERATIONS {
			let op = &spec["paths"][path][method];
			assert_eq!(op["operationId"], id, "{method} {path}");
			assert_eq!(op["summary"], summary, "{method} {path}");
			assert_eq!(op["description"], description, "{method} {path}");
		}
		for id in [
			"postApiDomainV1Create",
			"getApiDomainV1List",
			"getApiDomainV1NameserversByDomain_id",
			"postApiDomainV1VerifyByDomain_id",
			"getApiDomainV1ByDomain_id",
			"patchApiDomainV1ByDomain_id",
			"deleteApiDomainV1ByDomain_id",
		] {
			let (method, path, ..) = OPERATIONS.iter().find(|op| op.2 == id).unwrap();
			assert!(
				spec["paths"][*path][*method]["x-codeSamples"].is_array(),
				"{id}"
			);
		}
		// Session-only and unauthenticated routes declare no security.
		assert!(
			spec["paths"]["/api/domain/v1/nameservers/{domain_id}"]["get"]["security"].is_null()
		);
		assert!(spec["paths"]["/api/domain/v1/create"]["post"]["security"].is_array());
	}
}
