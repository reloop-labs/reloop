use axum::{
	body::Body,
	extract::{OriginalUri, Query, State},
	http::{HeaderMap, StatusCode, header, request::Parts},
	response::{IntoResponse, Response},
};
use reloop_service::{
	ApiError,
	auth::{AuthContext, Authenticator},
	error::ApiErrorBody,
	middleware::{client_ip::client_ip_from_parts, route_limit::RouteLimit},
};
use serde::Deserialize;
use utoipa::IntoParams;

use super::{errors, fail, route_limit, with_headers};
use crate::{
	export::{
		access::{self, Access},
		storage, token,
	},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "export-contacts-download",
	max: 30,
	window_seconds: 60,
};

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DownloadQuery {
	/// Signed download token
	pub token: Option<String>,
}

/// The client IP, for the per-IP route limit.
pub struct ClientIp(pub Option<String>);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for ClientIp {
	type Rejection = std::convert::Infallible;

	async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
		Ok(Self(client_ip_from_parts(parts).map(|ip| ip.to_string())))
	}
}

/// Download Emailed Export
///
/// Downloads a previously emailed contacts CSV via its signed 7-day token. The caller must be signed in as a member of the organization that created the export (session cookie, or an unrestricted API key of that organization). Browsers without a session are redirected to the dashboard login and returned to the download.
#[utoipa::path(
	get,
	path = "/v1/export/download",
	operation_id = "getApiContactsV1ExportDownload",
	tag = "Contact",
	params(DownloadQuery),
	responses(
		(status = 200, description = "The CSV", content_type = "text/csv"),
		(status = 302, description = "Signed-out browser: sent to the dashboard login"),
		(status = 400, description = "No token", body = ApiErrorBody),
		(status = 401, description = "No credentials", body = ApiErrorBody),
		(status = 403, description = "Not a member of the export's organization, or a restricted API key", body = ApiErrorBody),
		(status = 410, description = "Link expired or invalid, or the file was cleaned up", body = ApiErrorBody),
		(status = 429, body = ApiErrorBody),
	)
)]
pub async fn download_export(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	OriginalUri(uri): OriginalUri,
	headers: HeaderMap,
	query: Result<Query<DownloadQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
	let limit_headers = match route_limit(&state.redis, &LIMIT, ip.as_deref()).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	let token = query
		.ok()
		.and_then(|Query(q)| q.token)
		.filter(|t| !t.is_empty());
	let Some(token) = token else {
		return fail(errors::missing_token(), &limit_headers);
	};
	match download(&state, &state.auth, &uri, &headers, &token).await {
		Ok(response) => with_headers(response, &limit_headers),
		Err(error) => fail(error, &limit_headers),
	}
}

async fn download(
	state: &AppState,
	auth: &Authenticator,
	uri: &axum::http::Uri,
	headers: &HeaderMap,
	token: &str,
) -> Result<Response, ApiError> {
	let Some(payload) = token::verify(token, &state.config.export_download_secret) else {
		return Err(errors::link_invalid());
	};

	let ctx: Option<AuthContext> = auth.auth_no_org(headers).await;
	let decision = access::decide(
		ctx.as_ref(),
		&payload.organization_id,
		async |user_id: &str| {
			Ok(
				reloop_service::membership::is_member(&state.db, user_id, &payload.organization_id)
					.await?,
			)
		},
		async |ctx: &AuthContext| {
			Ok(reloop_service::scope::for_caller(&state.db, ctx)
				.await?
				.is_restricted())
		},
	)
	.await
	.map_err(errors::database)?;

	match decision {
		Access::Allow => {}
		Access::Login => {
			let accept = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok());
			if access::wants_html(accept) {
				let return_to = uri
					.path_and_query()
					.map_or_else(|| uri.path().to_string(), |pq| pq.as_str().to_string());
				return Ok((
					StatusCode::FOUND,
					[
						(
							header::LOCATION,
							access::login_redirect_location(&return_to),
						),
						(header::CACHE_CONTROL, "no-store".to_string()),
					],
				)
					.into_response());
			}
			return Err(errors::login_required());
		}
		Access::Forbidden => return Err(errors::download_forbidden()),
	}

	let key = storage::file_key(&payload.organization_id, &payload.export_id);
	// Streamed from S3 rather than buffered: an export can be tens of MB.
	let body = match state.storage.get_stream(&key).await {
		Ok(stream) => Body::from_stream(stream),
		Err(error) => {
			tracing::info!(error = %format!("{error:#}"), "export file unavailable");
			return Err(errors::file_gone());
		}
	};
	Ok((
		StatusCode::OK,
		[
			(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
			(header::CONTENT_DISPOSITION, super::content_disposition()),
			// Per-user authorization: never store in shared caches.
			(header::CACHE_CONTROL, "private, no-store".to_string()),
		],
		body,
	)
		.into_response())
}
