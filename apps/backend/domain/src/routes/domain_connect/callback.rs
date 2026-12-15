//! `GET /v1/domain-connect/callback` (TS: `routes/domain-connect/callback/*`).
//! Unauthenticated; the TS `rateLimit` never applied (no organization), so no route limit.

use axum::{
	extract::State,
	http::{HeaderValue, StatusCode, header::LOCATION},
	response::{IntoResponse, Response},
};
use reloop_service::ApiError;

use super::{
	apply_url::DC_NONCE_PREFIX, db, discovery::encode_uri_component, models::CallbackQuery,
};
use crate::{extract::QueryParams, routes::verify::service::verify_dns_record, state::AppState};

/// Domain Connect Callback
///
/// Handles the redirect from the DNS provider after the user approves or denies DNS record changes
#[utoipa::path(
	get,
	path = "/v1/domain-connect/callback",
	tag = "Domain Connect",
	operation_id = "getApiDomainV1Domain-connectCallback",
	params(CallbackQuery)
)]
pub async fn callback(
	State(state): State<AppState>,
	QueryParams(query): QueryParams<CallbackQuery>,
) -> Response {
	let redirect_url = callback_controller(
		&state,
		query.state.as_deref(),
		query.error.as_deref(),
		query.error_description.as_deref(),
	)
	.await;

	// Redirect browser back to the frontend domain detail page or onboarding page
	redirect(&redirect_url)
}

/// Elysia's `redirect(url)`: 302 with `Location`. A URL that cannot be a
/// header value (a control character from the query) is a 500, as Bun's
/// `Headers` throws on it.
fn redirect(url: &str) -> Response {
	match HeaderValue::from_bytes(url.as_bytes()) {
		Ok(location) => (StatusCode::FOUND, [(LOCATION, location)]).into_response(),
		Err(error) => {
			ApiError::internal(format!("invalid redirect location: {error}")).into_response()
		}
	}
}

/// `callbackController`: the dashboard URL to send the browser back to.
pub async fn callback_controller(
	state: &AppState,
	dc_state: Option<&str>,
	error: Option<&str>,
	error_description: Option<&str>,
) -> String {
	let dashboard_base = format!("{}/dashboard", state.config.base_url);

	// 1. Parse state → domainId + nonce
	let Some(dc_state) = dc_state.filter(|s| !s.is_empty()) else {
		tracing::warn!("Domain Connect callback received without state parameter");
		return format!(
			"{dashboard_base}/domain?dc_status=error&dc_error={}",
			encode_uri_component("Invalid callback: missing state")
		);
	};

	let mut split = dc_state.split(':');
	let domain_id = split.next().unwrap_or_default();
	let nonce = split.next().unwrap_or_default();
	if domain_id.is_empty() || nonce.is_empty() {
		tracing::warn!("Domain Connect callback received with malformed state");
		return format!(
			"{dashboard_base}/domain?dc_status=error&dc_error={}",
			encode_uri_component("Invalid callback: malformed state")
		);
	}

	// 2. Validate nonce from Redis (one-time use)
	let nonce_key = format!("{DC_NONCE_PREFIX}:{nonce}");
	let stored_domain_id: Option<String> = state.cache.get(&nonce_key).await;
	if stored_domain_id.as_deref().filter(|s| !s.is_empty()) != Some(domain_id) {
		tracing::warn!("Domain Connect callback nonce validation failed for domain {domain_id}");
		return format!(
			"{dashboard_base}/domain/{domain_id}?dc_status=error&dc_error={}",
			encode_uri_component("Invalid or expired callback. Please try again.")
		);
	}

	// Delete nonce (single-use)
	state.cache.delete(&nonce_key).await;

	// 3. Handle error from DNS provider
	if let Some(error) = error.filter(|e| !e.is_empty()) {
		if error == "access_denied" {
			tracing::info!("User cancelled Domain Connect for domain {domain_id}");
			return format!("{dashboard_base}/domain/{domain_id}?dc_status=cancelled");
		}
		tracing::warn!(
			"Domain Connect error for domain {domain_id}: {error} - {}",
			error_description.unwrap_or("undefined")
		);
		let shown = error_description.filter(|d| !d.is_empty()).unwrap_or(error);
		return format!(
			"{dashboard_base}/domain/{domain_id}?dc_status=error&dc_error={}",
			encode_uri_component(shown)
		);
	}

	// 4. Look up domain to retrieve the correct organizationId
	let organization_id = match db::live_domain_organization(&state.db, domain_id).await {
		Ok(Some(organization_id)) => organization_id,
		Ok(None) => {
			tracing::warn!("Domain record not found for verification trigger: {domain_id}");
			return format!(
				"{dashboard_base}/domain/{domain_id}?dc_status=error&dc_error={}",
				encode_uri_component("Domain not found")
			);
		}
		Err(db_err) => {
			tracing::error!("Database error during Domain Connect callback: {db_err}");
			return format!(
				"{dashboard_base}/domain/{domain_id}?dc_status=error&dc_error={}",
				encode_uri_component("Database error during callback processing")
			);
		}
	};

	// 5. Success — trigger DNS verification
	tracing::info!("Domain Connect success for domain {domain_id}, triggering verification");
	if let Err(err) = verify_dns_record(state, domain_id, &organization_id).await {
		tracing::warn!(
			"Post-DC verification trigger failed for {domain_id}: {}",
			err.body.message
		);
	}

	format!("{dashboard_base}/domain/{domain_id}?dc_status=success")
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::test_support::test_state;

	#[tokio::test]
	async fn missing_and_malformed_state_redirect_with_an_error() {
		let state = test_state();
		assert_eq!(
			callback_controller(&state, None, None, None).await,
			"https://local.reloop.sh/dashboard/domain?dc_status=error&dc_error=Invalid%20callback%3A%20missing%20state"
		);
		assert_eq!(
			callback_controller(&state, Some(""), None, None).await,
			"https://local.reloop.sh/dashboard/domain?dc_status=error&dc_error=Invalid%20callback%3A%20missing%20state"
		);
		assert_eq!(
			callback_controller(&state, Some("domain_1"), None, None).await,
			"https://local.reloop.sh/dashboard/domain?dc_status=error&dc_error=Invalid%20callback%3A%20malformed%20state"
		);
		assert_eq!(
			callback_controller(&state, Some(":abc"), None, None).await,
			"https://local.reloop.sh/dashboard/domain?dc_status=error&dc_error=Invalid%20callback%3A%20malformed%20state"
		);
	}

	#[test]
	fn redirects_are_302_and_bad_locations_are_500() {
		let response = redirect("https://local.reloop.sh/dashboard/domain/x?dc_status=success");
		assert_eq!(response.status(), StatusCode::FOUND);
		assert_eq!(
			response.headers()[LOCATION],
			"https://local.reloop.sh/dashboard/domain/x?dc_status=success"
		);
		assert_eq!(
			redirect("https://x/\r\nSet-Cookie: a=b").status(),
			StatusCode::INTERNAL_SERVER_ERROR
		);
	}
}
