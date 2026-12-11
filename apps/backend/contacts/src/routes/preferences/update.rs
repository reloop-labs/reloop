//! `POST /update` (public): toggle one public channel.

use axum::{
	Json,
	body::Bytes,
	extract::State,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, middleware::route_limit::RouteLimit};
use serde::{Deserialize, Serialize};

use super::{database, db, get_data::contact_not_found, parse_body, verify};
use crate::{
	routes::export::{download::ClientIp, fail, route_limit, with_headers},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "update-preference",
	max: 30,
	window_seconds: 60,
};

/// The token is in the body, not the URL.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBody {
	pub token: String,
	pub channel_id: String,
	pub subscribe: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateResponse {
	pub success: bool,
	pub channel_id: String,
	pub status: &'static str,
}

/// `ChannelErrors.notFound`.
fn channel_not_found(channel_id: &str) -> ApiError {
	ApiError::new(404, "Channel not found")
		.why(format!(
			"The channel with ID \"{channel_id}\" was not found or you don't have permission to access it."
		))
		.fix("Verify the channel ID and ensure it exists in your organization.")
}

pub async fn update_preference(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	body: Bytes,
) -> Response {
	let body: UpdateBody = match parse_body(&body) {
		Ok(body) => body,
		Err(error) => return error.into_response(),
	};
	let limit_headers = match route_limit(&state.redis, &LIMIT, ip.as_deref()).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	match update(&state, body).await {
		Ok(response) => with_headers(Json(response).into_response(), &limit_headers),
		Err(error) => fail(error, &limit_headers),
	}
}

async fn update(state: &AppState, body: UpdateBody) -> Result<UpdateResponse, ApiError> {
	let token = verify(state, &body.token)?;
	let org = &token.organization_id;
	if !db::public_channel_exists(&state.db, org, &body.channel_id)
		.await
		.map_err(database)?
	{
		return Err(channel_not_found(&body.channel_id));
	}
	let status = if body.subscribe {
		"enrolled"
	} else {
		"unenrolled"
	};
	// The TS inserted without checking the contact, so a deleted contact
	// hit a foreign-key error (500); here it is a 404.
	if !db::set_enrollment(&state.db, org, &token.contact_id, &body.channel_id, status)
		.await
		.map_err(database)?
	{
		return Err(contact_not_found());
	}
	tracing::info!(
		contact_id = token.contact_id,
		channel_id = body.channel_id,
		status,
		"Preference updated"
	);
	Ok(UpdateResponse {
		success: true,
		channel_id: body.channel_id,
		status,
	})
}
