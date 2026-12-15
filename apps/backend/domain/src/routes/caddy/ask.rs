//! `GET /v1/caddy/ask` (TS: `routes/caddy/ask/*`).
//! Hidden from OpenAPI. Unauthenticated; no User-Agent required.
//!
//! Caddy GETs `?domain=<hostname>` before obtaining a certificate. A 2xx
//! response allows issuance; any other status denies it.
//! See <https://caddyserver.com/docs/caddyfile/options#on-demand-tls>.

use axum::{
	Json,
	extract::State,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_service::error::{API_ERRORS_DOCS_URL, api_error_code};
use serde::Deserialize;
use serde_json::{Value, json};

use super::db;
use crate::{extract::QueryParams, state::AppState};

/// The ask query.
#[derive(Debug, Default, Deserialize)]
pub struct AskQuery {
	/// Hostname Caddy wants a certificate for (customer tracking CNAME host)
	pub domain: Option<String>,
}

/// Caddy on-demand TLS ask
///
/// Internal endpoint for Caddy: returns 200 when the hostname is an active custom tracking domain (verified CNAME), otherwise 404. Used to gate automatic TLS certificate issuance.
pub async fn caddy_ask(
	State(state): State<AppState>,
	QueryParams(query): QueryParams<AskQuery>,
) -> Response {
	let hostname = query.domain.as_deref().map(str::trim).unwrap_or_default();
	if hostname.is_empty() {
		return (StatusCode::BAD_REQUEST, Json(missing_domain_body())).into_response();
	}

	if !is_active_tracking_hostname(&state, hostname).await {
		// Non-2xx denies certificate issuance (Caddy on_demand_tls.ask contract).
		return (StatusCode::NOT_FOUND, Json(json!({ "active": false }))).into_response();
	}

	Json(json!({ "active": true })).into_response()
}

/// The 400 for a missing `domain`: the route's own body, plus the `code`
/// and `link` that `apiErrorsPlugin` adds to every 4xx body with a
/// `message`.
fn missing_domain_body() -> Value {
	json!({
		"message": "Missing domain query parameter",
		"why": "Caddy on-demand TLS asks require ?domain=<hostname>.",
		"fix": "Call GET /api/domain/v1/caddy/ask?domain=link.example.com",
		"code": api_error_code(400),
		"link": API_ERRORS_DOCS_URL,
	})
}

/// `normalizeHostname`: a hostname from Caddy's on-demand TLS `ask` query,
/// trimmed, lowercased and without a trailing dot.
pub fn normalize_hostname(host: &str) -> String {
	let lower = host.trim().to_lowercase();
	match lower.strip_suffix('.') {
		Some(stripped) => stripped.to_string(),
		None => lower,
	}
}

/// `isActiveTrackingHostname`: whether `host` is an active custom tracking
/// domain (CNAME → link.*).
///
/// Caddy calls this before issuing a certificate for a customer tracking
/// host (e.g. `link.example.com`). Only active domains with a verified
/// tracking CNAME are allowed, which prevents open certificate issuance for
/// arbitrary SNI names.
pub async fn is_active_tracking_hostname(state: &AppState, host: &str) -> bool {
	let hostname = normalize_hostname(host);
	if hostname.is_empty() || hostname.contains('/') || hostname.contains(' ') {
		return false;
	}

	// Tracking host is always `{trackingSubdomain}.{domain}` (see log-incoming
	// and generateTrackingCNAMERecord + create-domain step-3).
	match db::is_active_tracking_host(&state.db, &hostname).await {
		Ok(active) => {
			tracing::info!("[CADDY-ASK] hostname={hostname} active={active}");
			active
		}
		Err(error) => {
			tracing::error!("[CADDY-ASK] Error checking hostname {hostname}: {error}");
			// Fail closed: never allow cert issuance when the check itself errors.
			false
		}
	}
}

/// `test/caddy-ask.test.ts`.
#[cfg(test)]
mod tests {
	use super::*;
	use crate::test_support::with_db;

	#[test]
	fn missing_domain_body_has_the_api_error_fields_last() {
		let body = missing_domain_body();
		let keys: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
		assert_eq!(keys, ["message", "why", "fix", "code", "link"]);
		assert_eq!(body["code"], "bad_request");
	}

	#[test]
	fn lowercases_and_trims() {
		assert_eq!(
			normalize_hostname("  Link.Example.COM  "),
			"link.example.com"
		);
	}

	#[test]
	fn strips_trailing_dns_root_dot() {
		assert_eq!(normalize_hostname("link.example.com."), "link.example.com");
	}

	#[test]
	fn empty_or_whitespace_only() {
		assert_eq!(normalize_hostname(""), "");
		assert_eq!(normalize_hostname("   "), "");
	}

	#[tokio::test]
	async fn only_active_tracking_domains_are_allowed() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("caddy").await;
			let name = format!("{}.example.test", fx.tag.to_lowercase());
			sqlx::query(
				"INSERT INTO domain (id, domain, organization_id, user_id, status, is_tracking_domain, tracking_subdomain, created_at, updated_at) \
				 VALUES ($1, $2, $3, $4, 'active', true, 'link', now(), now())",
			)
			.bind(format!("domain_{}", fx.tag))
			.bind(&name)
			.bind(&org)
			.bind(&user)
			.execute(&fx.state.db)
			.await
			.unwrap();
			let state = &fx.state;
			assert!(is_active_tracking_hostname(state, &format!(" LINK.{name}. ")).await);
			assert!(!is_active_tracking_hostname(state, &format!("other.{name}")).await);
			assert!(!is_active_tracking_hostname(state, "a/b").await);
			assert!(!is_active_tracking_hostname(state, "").await);
		})
		.await;
	}
}
