//! `POST /unsubscribe` (main list only) and `POST /unsubscribe-all` (main
//! list and every channel). Public; the token is in the body. Unknown
//! contacts still get success: the token is opaque.

use axum::{
	Json,
	body::Bytes,
	extract::State,
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, middleware::route_limit::RouteLimit};
use serde::{Deserialize, Serialize};

use super::{database, db, parse_body, unsubscribe_main_list, verify};
use crate::{
	routes::export::{download::ClientIp, fail, route_limit, with_headers},
	state::AppState,
};

const UNSUBSCRIBE: RouteLimit = RouteLimit {
	namespace: "unsubscribe",
	max: 30,
	window_seconds: 60,
};
const UNSUBSCRIBE_ALL: RouteLimit = RouteLimit {
	namespace: "unsubscribe-all",
	max: 30,
	window_seconds: 60,
};

#[derive(Debug, Deserialize)]
pub struct TokenBody {
	pub token: String,
}

#[derive(Debug, Serialize)]
pub struct Success {
	pub success: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeAllResponse {
	pub success: bool,
	pub updated_count: u64,
}

async fn limited<T: Serialize>(
	state: &AppState,
	limit: &RouteLimit,
	ip: Option<String>,
	body: Bytes,
	run: impl AsyncFnOnce(&AppState, TokenBody) -> Result<T, ApiError>,
) -> Response {
	let body: TokenBody = match parse_body(&body) {
		Ok(body) => body,
		Err(error) => return error.into_response(),
	};
	let limit_headers = match route_limit(&state.redis, limit, ip.as_deref()).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	match run(state, body).await {
		Ok(response) => with_headers(Json(response).into_response(), &limit_headers),
		Err(error) => fail(error, &limit_headers),
	}
}

pub async fn unsubscribe(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	body: Bytes,
) -> Response {
	limited(&state, &UNSUBSCRIBE, ip, body, async |state, body| {
		let token = verify(state, &body.token)?;
		let found = unsubscribe_main_list(state, &token).await?;
		tracing::info!(found, "Main-list unsubscribe processed");
		Ok(Success { success: true })
	})
	.await
}

pub async fn unsubscribe_all(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	body: Bytes,
) -> Response {
	limited(&state, &UNSUBSCRIBE_ALL, ip, body, async |state, body| {
		let token = verify(state, &body.token)?;
		if !unsubscribe_main_list(state, &token).await? {
			return Ok(UnsubscribeAllResponse {
				success: true,
				updated_count: 0,
			});
		}
		let updated_count = db::unenroll_all(&state.db, &token.organization_id, &token.contact_id)
			.await
			.map_err(database)?;
		Ok(UnsubscribeAllResponse {
			success: true,
			updated_count,
		})
	})
	.await
}
