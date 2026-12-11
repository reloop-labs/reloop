use axum::{
	body::Body,
	extract::{Query, State, rejection::QueryRejection},
	http::{StatusCode, header},
	response::{IntoResponse, Response},
};
use bytes::Bytes;
use reloop_service::{
	ApiError,
	auth::Auth,
	error::{ApiErrorBody, ApiFieldError},
	middleware::route_limit::RouteLimit,
};

use super::{errors, fail, route_limit, with_headers};
use crate::{
	export::{
		csv,
		query::{self, ExportFilter, MAX_ROWS, Pager, STREAM_LOCK_TTL_SECONDS},
		record::{self, LockGuard},
	},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "export-contacts",
	max: 5,
	window_seconds: 600,
};

/// A query string that does not match the schema (e.g. an unknown status).
pub(crate) fn query_error(rejection: QueryRejection) -> ApiError {
	ApiError::validation(
		"query",
		vec![ApiFieldError {
			path: String::new(),
			message: rejection.body_text(),
		}],
	)
}

/// Export Contacts CSV
///
/// Streams matching contacts as CSV with the active filters (search, status, channelId, groupId). Rate-limited to 5 exports per 10 minutes per organization with single-flight guard — use this instead of paging /list for exports. API keys restricted to specific domains get 403.
#[utoipa::path(
	get,
	path = "/v1/export",
	operation_id = "getApiContactsV1Export",
	tag = "Contact",
	params(ExportFilter),
	responses(
		(status = 200, description = "CSV of the matching contacts", content_type = "text/csv",
			headers(("X-Total-Count" = i64, description = "Rows in the file"))),
		(status = 401, body = ApiErrorBody),
		(status = 403, description = "Restricted API key", body = ApiErrorBody),
		(status = 404, description = "No contacts match", body = ApiErrorBody),
		(status = 413, description = "More than 200,000 contacts match", body = ApiErrorBody),
		(status = 429, description = "Rate limited or an export is already running", body = ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn export_contacts(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	query: Result<Query<ExportFilter>, QueryRejection>,
) -> Response {
	// Validated before the limit, as Elysia validates before its macros run.
	let filter = match query {
		Ok(Query(filter)) => filter,
		Err(rejection) => return query_error(rejection).into_response(),
	};
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let limit_headers = match route_limit(&state.redis, &LIMIT, Some(&organization_id)).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	let result = async {
		if super::is_restricted(&state.db, &ctx).await? {
			return Err(errors::restricted_key());
		}
		let too_long = filter.too_long();
		if !too_long.is_empty() {
			return Err(errors::filter_too_long("query", &too_long));
		}
		let total = query::count(&state.db, &organization_id, &filter)
			.await
			.map_err(errors::database)?;
		if total == 0 {
			return Err(errors::nothing_to_export());
		}
		if total > MAX_ROWS {
			return Err(errors::too_large(total));
		}
		// Single-flight per organization; SET NX EX is atomic.
		let cache = record::cache(&state.redis);
		let lock_key = record::stream_lock_key(&organization_id);
		if !record::acquire_lock(&cache, &lock_key, STREAM_LOCK_TTL_SECONDS).await {
			return Err(errors::stream_in_progress());
		}
		let lock = LockGuard::new(cache, lock_key);
		let pager = Pager::new(state.db.clone(), organization_id.clone(), filter, total);
		Ok((total, csv_stream(pager, lock)))
	}
	.await;

	match result {
		Ok((total, body)) => with_headers(
			(
				StatusCode::OK,
				[
					(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
					(header::CONTENT_DISPOSITION, super::content_disposition()),
					(
						header::HeaderName::from_static("x-total-count"),
						total.to_string(),
					),
					(header::CACHE_CONTROL, "no-store".to_string()),
				],
				body,
			)
				.into_response(),
			&limit_headers,
		),
		Err(error) => fail(error, &limit_headers),
	}
}

/// The header, then one chunk per page. The lock is released when the
/// stream ends, fails or is dropped (client gone).
fn csv_stream(pager: Pager, lock: LockGuard) -> Body {
	enum Step {
		Header(Pager, LockGuard),
		Rows(Pager, LockGuard),
	}
	let stream = futures_util::stream::unfold(Some(Step::Header(pager, lock)), |step| async move {
		match step? {
			Step::Header(pager, lock) => Some((
				Ok(Bytes::from_static(csv::HEADER.as_bytes())),
				Some(Step::Rows(pager, lock)),
			)),
			Step::Rows(mut pager, lock) => match pager.next_chunk().await {
				Ok(Some(chunk)) => Some((Ok(Bytes::from(chunk)), Some(Step::Rows(pager, lock)))),
				Ok(None) => {
					tracing::info!(exported = pager.exported(), "Contacts exported");
					lock.release().await;
					None
				}
				Err(error) => {
					tracing::error!(error = %error, "Error streaming contacts export");
					lock.release().await;
					Some((Err(std::io::Error::other(error)), None))
				}
			},
		}
	});
	Body::from_stream(stream)
}
