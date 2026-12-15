//! `GET /v1/track/click/{token}`: 302 to the destination
//! (`click.controllers.ts`, `click.route.ts`).
//!
//! Summary "Track Email Click"; description "Tracks when a recipient clicks
//! a link in an email and redirects them to the destination"; tag
//! `Tracking`; hidden.

use axum::{
	extract::{Path, State},
	http::{HeaderValue, StatusCode, header},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError, ApiResult,
	bus::events::{EMAIL_CLICKED, EMAIL_OPENED},
};
use serde_json::{Value, json};

use super::{TrackRequest, context_fields, db};
use crate::{
	errors,
	js::now_iso,
	state::AppState,
	tracking::{
		engagement::{
			EngagementContext, EngagementKind, RawRequest, engagement_context, raw_request,
		},
		token::{decode_tracking_token, raw_url_value},
	},
};

/// Track Email Click
///
/// Tracks when a recipient clicks a link in an email and redirects them to
/// the destination
pub async fn track_click(
	State(state): State<AppState>,
	Path(token): Path<String>,
	request: TrackRequest,
) -> ApiResult<Response> {
	let payload = decode_tracking_token(&token, &state.config.tracking_secret);
	let is_tracked = !payload.as_ref().is_some_and(|p| p.no_track);
	let Some((email_log_id, url)) = payload.and_then(|p| p.url.map(|url| (p.id, url))) else {
		tracing::warn!(
			token_len = token.len(),
			"Click tracking rejected: Invalid or tampered token"
		);
		return Err(errors::invalid_tracking_signature());
	};

	if is_tracked {
		let url_value = raw_url_value(&token).unwrap_or_else(|| Value::String(url.clone()));
		match record_click(&state, &email_log_id, &url, &url_value, &request).await {
			Ok(()) => {}
			// A structured error (the email log is gone) is the response.
			Err(ClickError::Api(error)) => return Err(error),
			Err(ClickError::Db(error)) => {
				tracing::error!(
					error = %error,
					email_log_id,
					url = %log_url(&url),
					"Failed to track email click"
				);
			}
		}
	}

	// `Response.redirect(url, 302)`: Bun throws (500) on a URL that cannot
	// be a header value.
	let location = HeaderValue::from_bytes(url.as_bytes()).map_err(ApiError::internal)?;
	Ok((StatusCode::FOUND, [(header::LOCATION, location)]).into_response())
}

/// Not in the TS (it logged the full URL and token): links often carry
/// secrets (password-reset, magic-login, invite tokens) in the query or
/// fragment, so logs get the URL without them. The full URL stays in
/// `email_event.metadata`, which only the owning organization reads.
fn log_url(url: &str) -> &str {
	url.find(['?', '#']).map_or(url, |end| &url[..end])
}

enum ClickError {
	Api(ApiError),
	Db(sqlx::Error),
}

impl From<sqlx::Error> for ClickError {
	fn from(error: sqlx::Error) -> Self {
		Self::Db(error)
	}
}

async fn record_click(
	state: &AppState,
	email_log_id: &str,
	url: &str,
	url_value: &Value,
	request: &TrackRequest,
) -> Result<(), ClickError> {
	let Some(organization_id) = db::email_log_organization(&state.db, email_log_id).await? else {
		tracing::warn!(
			email_log_id,
			url = %log_url(url),
			"Click tracking failed: Email log not found"
		);
		return Err(ClickError::Api(errors::invalid_tracking_signature()));
	};
	let organization_id = organization_id.filter(|o| !o.is_empty());

	let context = engagement_context(
		&state.geo,
		EngagementKind::Click,
		&request.headers,
		request.socket_ip,
	);
	let raw = raw_request(&request.headers, request.socket_ip);

	// `{ url, ...context }`.
	let mut metadata = serde_json::Map::new();
	metadata.insert("url".into(), url_value.clone());
	metadata.extend(context_fields(&context));
	let event_id = db::insert_event(
		&state.db,
		email_log_id,
		"clicked",
		&raw,
		&Value::Object(metadata),
	)
	.await?;

	tracing::info!(email_log_id, url = %log_url(url), "Email click tracked");

	// Opened before clicked, so automations waiting on an open see it first.
	if !context.machine
		&& let Some(organization_id) = &organization_id
	{
		infer_open_from_click(state, email_log_id, organization_id, &context, &raw).await?;
	}

	if let Some(organization_id) = organization_id {
		let payload = json!({
			"organizationId": organization_id,
			"emailLogId": email_log_id,
			"emailEventId": event_id,
			"url": url_value,
			"timestamp": now_iso(),
		});
		if let Err(error) = state.bus.publish(EMAIL_CLICKED, &payload).await {
			tracing::error!(
				email_log_id,
				error = %format!("{error:#}"),
				"Failed to publish EMAIL_CLICKED bus event"
			);
		}
	}
	Ok(())
}

/// `inferOpenFromClick`: a person who clicked a link has read the email,
/// even when the open pixel never loaded (images blocked, text-only view,
/// plain-text client). Record that open once, at the click's time, unless
/// a human open already exists. Machine opens (Apple Mail Privacy
/// Protection, scanners) don't count.
async fn infer_open_from_click(
	state: &AppState,
	email_log_id: &str,
	organization_id: &str,
	context: &EngagementContext,
	raw: &RawRequest,
) -> sqlx::Result<()> {
	if db::has_human_open(&state.db, email_log_id).await? {
		return Ok(());
	}

	// The click shows the reader's browser, not their email client:
	// `{ ...context, client: null, inferred: "click" }`.
	let mut metadata = context_fields(context);
	metadata.insert("client".into(), Value::Null);
	metadata.insert("inferred".into(), Value::String("click".into()));
	let event_id = db::insert_event(
		&state.db,
		email_log_id,
		"opened",
		raw,
		&Value::Object(metadata),
	)
	.await?;

	tracing::info!(email_log_id, "Email open inferred from click");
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
			"Failed to publish inferred EMAIL_OPENED bus event"
		);
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::log_url;

	#[test]
	fn logs_urls_without_query_or_fragment() {
		assert_eq!(
			log_url("https://app.example.com/reset?token=abc"),
			"https://app.example.com/reset"
		);
		assert_eq!(
			log_url("https://app.example.com/a#access_token=x"),
			"https://app.example.com/a"
		);
		assert_eq!(
			log_url("https://example.com/path"),
			"https://example.com/path"
		);
	}
}
