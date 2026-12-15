//! `GET /v1/track/open/{token}`: always the 1×1 PNG
//! (`open.controllers.ts`, `open.route.ts`).
//!
//! Summary "Track Email Open"; description "Serves a transparent pixel to
//! track when an email is opened"; tag `Tracking`; hidden.

use std::sync::LazyLock;

use axum::{
	extract::{Path, State},
	http::header,
	response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reloop_service::bus::events::EMAIL_OPENED;
use serde_json::{Value, json};

use super::{TrackRequest, context_fields, db};
use crate::js::now_iso;
use crate::{
	state::AppState,
	tracking::{
		engagement::{EngagementKind, engagement_context, raw_request},
		token::decode_tracking_token,
	},
};

static TRANSPARENT_PIXEL: LazyLock<Vec<u8>> = LazyLock::new(|| {
	STANDARD
		.decode(
			"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=",
		)
		.expect("valid pixel")
});

fn pixel() -> Response {
	(
		[
			(header::CONTENT_TYPE, "image/png"),
			(header::CACHE_CONTROL, "no-cache, no-store, must-revalidate"),
		],
		TRANSPARENT_PIXEL.clone(),
	)
		.into_response()
}

/// Track Email Open
///
/// Serves a transparent pixel to track when an email is opened
pub async fn track_open(
	State(state): State<AppState>,
	Path(token): Path<String>,
	request: TrackRequest,
) -> Response {
	let Some(payload) = decode_tracking_token(&token, &state.config.tracking_secret) else {
		tracing::warn!(token, "Open tracking rejected: Invalid or tampered token");
		return pixel();
	};
	let email_log_id = payload.id;

	if let Err(error) = record_open(&state, &email_log_id, &request).await {
		tracing::error!(
			error = %error,
			email_log_id,
			"Failed to track email open"
		);
	}

	pixel()
}

async fn record_open(
	state: &AppState,
	email_log_id: &str,
	request: &TrackRequest,
) -> sqlx::Result<()> {
	let Some(organization_id) = db::email_log_organization(&state.db, email_log_id).await? else {
		tracing::warn!(email_log_id, "Open tracking failed: Email log not found");
		return Ok(());
	};

	let raw = raw_request(&request.headers, request.socket_ip);
	let context = engagement_context(
		&state.geo,
		EngagementKind::Open,
		&request.headers,
		request.socket_ip,
	);
	let metadata = Value::Object(context_fields(&context));
	let event_id = db::insert_event(&state.db, email_log_id, "opened", &raw, &metadata).await?;

	tracing::info!(email_log_id, "Email open tracked");

	if let Some(organization_id) = organization_id.filter(|o| !o.is_empty()) {
		let payload = json!({
			"organizationId": organization_id,
			"emailLogId": email_log_id,
			"emailEventId": event_id,
			"timestamp": now_iso(),
		});
		if let Err(error) = state.bus.publish(EMAIL_OPENED, &payload).await {
			tracing::error!(
				email_log_id,
				error = %format!("{error:#}"),
				"Failed to publish EMAIL_OPENED bus event"
			);
		}
	}
	Ok(())
}
