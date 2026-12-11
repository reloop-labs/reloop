//! `POST /one-click/{token}`: RFC 8058 one-click unsubscribe.
//!
//! Gmail and Yahoo POST `List-Unsubscribe=One-Click` to the
//! `List-Unsubscribe` URL. The signed token in the path is the credential
//! (it must be in the path: providers POST to the URL as is). The body is
//! never read, so any content type is accepted.
//!
//! Limits (`one-click.limits.ts`): providers post from a few shared egress
//! IPs, so a correctly signed token is never refused. Its work is bounded
//! per contact instead: past [`CONTACT_BUDGET`] hits in a minute the
//! contact was already unsubscribed by the earlier hits, so we answer
//! success without touching the database. Only tokens that fail
//! verification are limited per IP, and with 400 rather than 401 so the
//! shared failed-auth throttle never locks a provider's IP out.
//!
//! Expired but correctly signed tokens still unsubscribe: links in old mail
//! must keep working, and opting out is always safe.

use axum::{
	Json,
	extract::{Path, State},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError,
	middleware::route_limit::{RouteLimit, check_route_limit},
	unsubscribe::{VerifyOptions, verify_preferences_token},
};

use super::{database, db, unsubscribe::Success, unsubscribe_main_list};
use crate::{routes::export::download::ClientIp, state::AppState};

/// Signed requests per contact per window before the database is skipped.
pub const CONTACT_BUDGET: RouteLimit = RouteLimit {
	namespace: "one-click-contact",
	max: 20,
	window_seconds: 60,
};
/// Unverifiable tokens per IP per window before 429.
pub const INVALID_PER_IP: RouteLimit = RouteLimit {
	namespace: "one-click-invalid",
	max: 30,
	window_seconds: 60,
};

fn too_many_invalid() -> ApiError {
	ApiError::new(429, "Too many requests")
		.why("Too many invalid unsubscribe tokens from this client.")
		.fix("Use the unsubscribe link exactly as it appears in the email.")
}

fn invalid_token() -> ApiError {
	ApiError::new(400, "Invalid unsubscribe token")
		.why("The unsubscribe token's signature did not verify.")
		.fix("Use the unsubscribe link exactly as it appears in the email.")
}

pub async fn one_click_unsubscribe(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	Path(token): Path<String>,
) -> Response {
	match run(&state, ip.as_deref(), &token).await {
		Ok(()) => Json(Success { success: true }).into_response(),
		Err(error) => error.into_response(),
	}
}

async fn run(state: &AppState, ip: Option<&str>, token: &str) -> Result<(), ApiError> {
	let Some(token) = verify_preferences_token(
		token,
		&state.config.preferences_secret,
		VerifyOptions {
			allow_expired: true,
		},
	) else {
		if let Some(ip) = ip {
			let key = format!("rate-limit:mgmt:{}:{ip}", INVALID_PER_IP.namespace);
			if check_route_limit(&state.redis, &key, &INVALID_PER_IP)
				.await
				.limited
			{
				return Err(too_many_invalid());
			}
		}
		return Err(invalid_token());
	};

	let key = format!(
		"rate-limit:mgmt:{}:{}:{}",
		CONTACT_BUDGET.namespace, token.organization_id, token.contact_id
	);
	if check_route_limit(&state.redis, &key, &CONTACT_BUDGET)
		.await
		.limited
	{
		tracing::info!(
			contact_id = token.contact_id,
			"One-click unsubscribe repeated; already processed"
		);
		return Ok(());
	}

	// Unknown contacts get success too: the token is opaque, and providers
	// should not retry a dead URL.
	if !unsubscribe_main_list(state, &token).await? {
		return Ok(());
	}
	db::unenroll_all(&state.db, &token.organization_id, &token.contact_id)
		.await
		.map_err(database)?;
	tracing::info!(
		contact_id = token.contact_id,
		"One-click unsubscribe completed"
	);
	Ok(())
}
