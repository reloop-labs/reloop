//! `GET /v1/domain-connect/discover/{domain_id}` (TS: `routes/domain-connect/discover/*, utils/domain-connect-discovery.ts`).
//! Route limit `route_limit::DC_DISCOVER`.

use axum::{
	Json,
	extract::{Path, State},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use reloop_webhook_delivery::http::PinnedClient;

use super::{
	discovery::discover_domain_connect, models::DiscoverResponse, parts::get_domain_connect_parts,
};
use crate::{errors, route_limit, shared::rows, state::AppState};

/// Discover Domain Connect Support
///
/// Checks if the domain's DNS provider supports Domain Connect and has onboarded the Reloop template
#[utoipa::path(
	get,
	path = "/v1/domain-connect/discover/{domain_id}",
	tag = "Domain Connect",
	operation_id = "getApiDomainV1Domain-connectDiscoverByDomain_id",
	params(("domain_id" = String, Path)),
	responses(
		(status = 200, body = DiscoverResponse),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn discover(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(domain_id): Path<String>,
) -> Response {
	route_limit::limited(&state, &ctx, &route_limit::DC_DISCOVER, async {
		let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
		match discover_controller(&state, &domain_id, organization_id).await {
			Ok(body) => Json(body).into_response(),
			Err(error) => error.into_response(),
		}
	})
	.await
}

/// `discoverController`.
async fn discover_controller(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<DiscoverResponse> {
	// 1. Fetch domain from DB, verify ownership
	let Some(domain_record) = rows::find_domain(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain::domain_not_found(domain_id));
	};

	// 2. Extract root domain for DC discovery
	let root_domain = get_domain_connect_parts(&domain_record.domain).domain;

	// 3. Run DC discovery
	tracing::info!("Running Domain Connect discovery for {root_domain}");
	let result = discover_domain_connect(
		&state.resolver,
		PinnedClient::shared(),
		&root_domain,
		&state.config.domain_connect_provider_id,
		&state.config.domain_connect_service_id,
	)
	.await;

	Ok(DiscoverResponse {
		supported: result.supported,
		template_supported: result.template_supported,
		provider: result.provider,
		error: result.error,
	})
}
