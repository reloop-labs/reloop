//! `GET /v1/domain-connect/apply-url/{domain_id}` (TS: `routes/domain-connect/apply-url/*, utils/domain-connect-{signer,parts}.ts`).
//! Route limit `route_limit::DC_APPLY`.

use std::sync::LazyLock;

use axum::{
	Json,
	extract::{Path, State},
	response::{IntoResponse, Response},
};
use regex::Regex;
use reloop_service::{ApiError, ApiResult, auth::Auth};
use reloop_webhook_delivery::http::PinnedClient;

use super::{
	discovery::discover_domain_connect,
	models::{ApplyUrlQuery, ApplyUrlResponse},
	parts::get_domain_connect_parts,
	signer::sign_domain_connect_request,
};
use crate::{errors, extract::QueryParams, route_limit, shared::rows, state::AppState};

/// 10 minutes.
pub const DC_NONCE_TTL: u64 = 600;
pub const DC_NONCE_PREFIX: &str = "dc-nonce";

/// `/p=([^;]+)/`.
static DOMAIN_KEY: LazyLock<Regex> =
	LazyLock::new(|| Regex::new("p=([^;]+)").expect("valid regex"));

/// Get Domain Connect Apply URL
///
/// Builds a signed Domain Connect apply URL that redirects the user to their DNS provider's consent page
#[utoipa::path(
	get,
	path = "/v1/domain-connect/apply-url/{domain_id}",
	tag = "Domain Connect",
	operation_id = "getApiDomainV1Domain-connectApply-urlByDomain_id",
	params(("domain_id" = String, Path), ApplyUrlQuery),
	responses(
		(status = 200, body = ApplyUrlResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn apply_url(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(domain_id): Path<String>,
	QueryParams(query): QueryParams<ApplyUrlQuery>,
) -> Response {
	route_limit::limited(&state, &ctx, &route_limit::DC_APPLY, async {
		let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
		match apply_url_controller(
			&state,
			&domain_id,
			organization_id,
			query.group_ids.as_deref(),
		)
		.await
		{
			Ok(body) => Json(body).into_response(),
			Err(error) => error.into_response(),
		}
	})
	.await
}

/// `determineGroupIds`: which record groups to apply for the domain's
/// settings.
pub fn determine_group_ids(
	is_sending_email_enabled: bool,
	is_receiving_email_enabled: bool,
	is_click_tracking_enabled: bool,
	is_open_tracking_enabled: bool,
) -> Vec<String> {
	// DKIM always included
	let mut groups = vec!["verification".to_string()];
	if is_sending_email_enabled {
		groups.push("sending".into()); // SPF + DMARC
	}
	if is_receiving_email_enabled {
		groups.push("receiving".into()); // MX
	}
	if is_click_tracking_enabled || is_open_tracking_enabled {
		groups.push("tracking".into()); // CNAME
	}
	groups
}

/// The DKIM public key from a DKIM TXT value (`p=...`, trimmed).
pub fn extract_domain_key(value: &str) -> Option<String> {
	DOMAIN_KEY
		.captures(value)
		.and_then(|c| c.get(1))
		.map(|m| m.as_str().trim().to_string())
}

/// What the apply query string is built from.
pub struct ApplyParams<'a> {
	pub dc_domain: &'a str,
	pub dc_host: &'a str,
	pub domain_key: &'a str,
	pub group_ids: &'a [String],
	pub redirect_uri: &'a str,
	pub state: &'a str,
}

/// The `URLSearchParams` (without `key` and `sig`), in the TS order.
pub fn apply_query_pairs(params: &ApplyParams<'_>) -> Vec<(&'static str, String)> {
	let mut pairs = vec![("domain", params.dc_domain.to_string())];
	if !params.dc_host.is_empty() {
		pairs.push(("host", params.dc_host.to_string()));
	}
	pairs.push(("domainKey", params.domain_key.to_string()));
	pairs.push(("groupId", params.group_ids.join(",")));
	pairs.push(("redirect_uri", params.redirect_uri.to_string()));
	pairs.push(("state", params.state.to_string()));
	pairs
}

/// `URLSearchParams.toString()`.
pub fn search_params(pairs: &[(&str, String)]) -> String {
	let mut serializer = form_urlencoded::Serializer::new(String::new());
	for (name, value) in pairs {
		serializer.append_pair(name, value);
	}
	serializer.finish()
}

/// `applyUrlController`.
async fn apply_url_controller(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	group_ids: Option<&str>,
) -> ApiResult<ApplyUrlResponse> {
	let config = &state.config;

	// 1. Fetch domain + DNS records from DB
	let Some(record) = rows::find_domain_with_records(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain::domain_not_found(domain_id));
	};
	let domain_name = record.domain.domain.as_str();

	// 2. Run DC discovery to get urlSyncUX
	let root_domain = get_domain_connect_parts(domain_name).domain;
	let discovery = discover_domain_connect(
		&state.resolver,
		PinnedClient::shared(),
		&root_domain,
		&config.domain_connect_provider_id,
		&config.domain_connect_service_id,
	)
	.await;

	let url_sync_ux = match (&discovery.url_sync_ux, discovery.supported) {
		(Some(url), true) if !url.is_empty() => url.clone(),
		_ => {
			let reason = discovery
				.error
				.as_deref()
				.filter(|e| !e.is_empty())
				.unwrap_or("DNS provider does not support Domain Connect");
			return Err(errors::domain::invalid_domain(domain_name, Some(reason)));
		}
	};

	if !discovery.template_supported {
		return Err(errors::domain::invalid_domain(
			domain_name,
			Some("DNS provider has not onboarded the Reloop template yet"),
		));
	}

	// 3. Extract the DKIM public key from stored records
	let Some(dkim_record) = record
		.dns_records
		.iter()
		.find(|r| r.record_type == "TXT" && r.name.contains("_domainkey"))
	else {
		return Err(errors::domain::invalid_domain(
			domain_name,
			Some("DKIM record not found for this domain"),
		));
	};

	let Some(domain_key) = extract_domain_key(&dkim_record.value) else {
		return Err(errors::domain::invalid_domain(
			domain_name,
			Some("Could not extract DKIM public key"),
		));
	};

	// 4. Split domain into DC parts
	let parts = get_domain_connect_parts(domain_name);

	// 5. Determine which groupIds to apply
	let resolved_group_ids: Vec<String> = match group_ids.filter(|g| !g.is_empty()) {
		Some(group_ids) => group_ids.split(',').map(|g| g.trim().to_string()).collect(),
		None => determine_group_ids(
			record.domain.is_sending_email_enabled,
			record.domain.is_receiving_email_enabled,
			record.domain.is_click_tracking_enabled,
			record.domain.is_open_tracking_enabled,
		),
	};

	// 6. Generate nonce for CSRF protection
	let nonce = uuid::Uuid::new_v4().to_string();
	let dc_state = format!("{domain_id}:{nonce}");
	state
		.cache
		.set(
			&format!("{DC_NONCE_PREFIX}:{nonce}"),
			&domain_id,
			Some(DC_NONCE_TTL),
		)
		.await;

	// 7. Build the callback URL
	let callback_url = format!("{}/api/domain/v1/domain-connect/callback", config.base_url);

	// 8. Build query string
	let mut pairs = apply_query_pairs(&ApplyParams {
		dc_domain: &parts.domain,
		dc_host: &parts.host,
		domain_key: &domain_key,
		group_ids: &resolved_group_ids,
		redirect_uri: &callback_url,
		state: &dc_state,
	});

	// 9. Sign the query string (required for syncPubKeyDomain templates / Cloudflare)
	let private_key = config.domain_connect_signing_private_key.as_str();
	if private_key.is_empty() {
		return Err(errors::domain::invalid_domain(
			domain_name,
			Some("Domain Connect signing key is not configured"),
		));
	}

	let query_string = search_params(&pairs);
	let signature = sign_domain_connect_request(&query_string, private_key)
		.map_err(|e| ApiError::internal(format!("{e:#}")))?;
	// Cloudflare requires `sig` to be the last query parameter; `key` must come before it.
	pairs.push(("key", config.domain_connect_signing_pub_key_id.clone()));
	pairs.push(("sig", signature));

	// 10. Build the full apply URL
	let apply_url = format!(
		"{url_sync_ux}/v2/domainTemplates/providers/{}/services/{}/apply?{}",
		config.domain_connect_provider_id,
		config.domain_connect_service_id,
		search_params(&pairs)
	);

	tracing::info!("Generated Domain Connect apply URL for {domain_name}");

	Ok(ApplyUrlResponse {
		apply_url,
		provider: discovery
			.provider
			.ok_or_else(|| ApiError::internal("Domain Connect discovery returned no provider"))?,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn group_ids_follow_the_domain_settings() {
		assert_eq!(
			determine_group_ids(true, true, false, false),
			["verification", "sending", "receiving"]
		);
		assert_eq!(
			determine_group_ids(false, false, false, true),
			["verification", "tracking"]
		);
	}

	#[test]
	fn domain_key_is_the_p_tag() {
		assert_eq!(
			extract_domain_key("v=DKIM1; k=rsa; p=MIIBIjAN ; t=s").as_deref(),
			Some("MIIBIjAN")
		);
		assert_eq!(extract_domain_key("v=DKIM1; k=rsa; p=;"), None);
	}

	#[test]
	fn query_string_is_url_search_params() {
		let pairs = apply_query_pairs(&ApplyParams {
			dc_domain: "example.com",
			dc_host: "send",
			domain_key: "MII+/=",
			group_ids: &["verification".into(), "sending".into()],
			redirect_uri: "https://local.reloop.sh/api/domain/v1/domain-connect/callback",
			state: "domain_1:abc",
		});
		assert_eq!(
			search_params(&pairs),
			"domain=example.com&host=send&domainKey=MII%2B%2F%3D&groupId=verification%2Csending&redirect_uri=https%3A%2F%2Flocal.reloop.sh%2Fapi%2Fdomain%2Fv1%2Fdomain-connect%2Fcallback&state=domain_1%3Aabc"
		);
		let apex = apply_query_pairs(&ApplyParams {
			dc_domain: "example.com",
			dc_host: "",
			domain_key: "k",
			group_ids: &[],
			redirect_uri: "r",
			state: "s",
		});
		assert_eq!(
			search_params(&apex),
			"domain=example.com&domainKey=k&groupId=&redirect_uri=r&state=s"
		);
	}
}
