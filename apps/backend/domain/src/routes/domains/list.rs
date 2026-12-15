//! `GET /v1/list` (TS: `routes/domain/list-domains/*`).

use std::collections::HashMap;

use axum::{Json, extract::State};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	pagination::{decode_cursor, encode_cursor},
};

use super::{
	db::{self, ListFilter},
	models::{DomainListResponse, DomainQuery, DomainResponse, DomainStatus},
};
use crate::{
	extract::{QueryParams, field_error, is_numeric, js_len, js_to_number},
	state::AppState,
};

/// `DOMAIN_LIST_WEBHOOK_EVENT.id`.
pub const DOMAIN_LIST_EVENT: &str = "domain.list";

/// A JS number as JSON: integers without a fraction (`1`, not `1.0`).
fn js_number(value: f64) -> serde_json::Number {
	if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
		serde_json::Number::from(value as i64)
	} else {
		serde_json::Number::from_f64(value).unwrap_or_else(|| serde_json::Number::from(0))
	}
}

/// The query after Elysia's checks and transforms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ListParams {
	pub page: f64,
	pub limit: f64,
	pub status: Option<DomainStatus>,
}

const STATUSES: [DomainStatus; 5] = [
	DomainStatus::Pending,
	DomainStatus::Verifying,
	DomainStatus::Active,
	DomainStatus::Suspended,
	DomainStatus::Failed,
];

/// `t.Numeric`'s range check, run by its `Decode` after the schema check
/// passed: Elysia reports it as a `property` error at `/`.
fn decode_numeric(value: Option<&str>, default: f64, maximum: Option<f64>) -> ApiResult<f64> {
	let Some(value) = value else {
		return Ok(default);
	};
	let number = js_to_number(value);
	let out_of_range =
		|message: String| ApiError::validation("property", vec![field_error("/", message)]);
	if !number.is_finite() {
		return Err(out_of_range("Expected number".into()));
	}
	if number < 1.0 {
		return Err(out_of_range(
			"Expected number to be greater or equal to 1".into(),
		));
	}
	if let Some(maximum) = maximum
		&& number > maximum
	{
		return Err(out_of_range(format!(
			"Expected number to be less or equal to {maximum}"
		)));
	}
	Ok(number)
}

/// `DomainModel.domainQuery` as Elysia checked it: first the schema (every
/// failing field, as `query` errors), then `page` and `limit` decoded and
/// range checked.
pub(super) fn validate(query: &DomainQuery) -> ApiResult<ListParams> {
	let mut errors = Vec::new();
	if let Some(cursor) = &query.cursor
		&& js_len(cursor) > 512
	{
		errors.push(field_error(
			"/cursor",
			"Expected string length less or equal to 512",
		));
	}
	for (path, value) in [("page", &query.page), ("limit", &query.limit)] {
		if let Some(value) = value
			&& !is_numeric(value)
		{
			errors.push(field_error(
				format!("/{path}"),
				format!("Property '{path}' should be one of: 'numeric', 'number'"),
			));
		}
	}
	let status = match query.status.as_deref() {
		None => None,
		Some(value) => {
			let status = STATUSES.into_iter().find(|status| status.as_str() == value);
			if status.is_none() {
				errors.push(field_error(
					"/status",
					"Property 'status' should be one of: 'string', 'string', 'string', 'string', 'string'",
				));
			}
			status
		}
	};
	if !errors.is_empty() {
		return Err(ApiError::validation("query", errors));
	}
	let page = decode_numeric(query.page.as_deref(), 1.0, None)?;
	let limit = decode_numeric(query.limit.as_deref(), 10.0, Some(100.0))?;
	Ok(ListParams {
		page,
		limit,
		status,
	})
}

/// List domains
///
/// Retrieves a paginated list of domains with optional filters
#[utoipa::path(
	get,
	path = "/v1/list",
	tag = "Domains",
	operation_id = "getApiDomainV1List",
	params(DomainQuery),
	responses(
		(status = 200, body = DomainListResponse),
		(status = 403, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn list_domains(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	QueryParams(query): QueryParams<DomainQuery>,
) -> ApiResult<Json<DomainListResponse>> {
	let params = validate(&query)?;
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	list_domains_controller(&state, &organization_id, &query, params)
		.await
		.map(Json)
		.inspect_err(|_| tracing::error!("Error listing domains"))
}

/// `listDomainsController`.
pub(super) async fn list_domains_controller(
	state: &AppState,
	organization_id: &str,
	query: &DomainQuery,
	params: ListParams,
) -> ApiResult<DomainListResponse> {
	let ListParams {
		page,
		limit,
		status,
	} = params;
	// With a cursor, pagination is keyset-based and `page` is ignored.
	let position = match query.cursor.as_deref().filter(|cursor| !cursor.is_empty()) {
		Some(cursor) => Some(decode_cursor(cursor)?),
		None => None,
	};
	let offset = if position.is_some() {
		0.0
	} else {
		(page - 1.0) * limit
	};
	// Postgres refuses a fractional or out-of-range LIMIT / OFFSET (the TS
	// answered 500); refuse it as a bad query instead.
	let as_int = |value: f64, path: &str| -> ApiResult<i64> {
		if value.fract() != 0.0 || value.abs() >= 9_007_199_254_740_992.0 {
			return Err(ApiError::validation(
				"query",
				vec![field_error(path, "Expected an integer page window")],
			));
		}
		Ok(value as i64)
	};
	let sql_limit = as_int(limit + 1.0, "/limit")?;
	let sql_offset = as_int(offset, "/page")?;

	let filter = ListFilter {
		organization_id,
		status: status.map(DomainStatus::as_str),
		q: query.q.as_deref().filter(|q| !q.is_empty()),
	};
	let total = db::count_domains(&state.db, &filter)
		.await
		.map_err(ApiError::internal)?;
	let mut rows = db::list_domains(&state.db, &filter, position.as_ref(), sql_limit, sql_offset)
		.await
		.map_err(ApiError::internal)?;

	// `toCursorPage(rows, limit)`.
	let page_size = (sql_limit - 1).max(0) as usize;
	let has_more = rows.len() > page_size;
	rows.truncate(page_size);
	let next_cursor = if has_more {
		rows.last()
			.map(|last| encode_cursor(last.created_at, &last.id))
	} else {
		None
	};

	// One grouped query per direction instead of one query per domain.
	let domain_ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
	let (mut records, sent, received) = if domain_ids.is_empty() {
		(HashMap::new(), HashMap::new(), HashMap::new())
	} else {
		let (records, sent, received) = tokio::try_join!(
			db::dns_records_of(&state.db, &domain_ids),
			db::sent_counts(&state.db, &domain_ids),
			db::received_counts(&state.db, &domain_ids),
		)
		.map_err(ApiError::internal)?;
		(records, sent, received)
	};

	let domains = rows
		.iter()
		.map(|row| {
			let row_records = records.remove(&row.id).unwrap_or_default();
			let mut item = DomainResponse::base(row, &row_records).with_row_extras(row);
			item.sent_count = Some(sent.get(&row.id).copied().unwrap_or(0));
			item.received_count = Some(received.get(&row.id).copied().unwrap_or(0));
			item
		})
		.collect();

	Ok(DomainListResponse {
		object: "domain",
		domains,
		total,
		page: js_number(page),
		limit: js_number(limit),
		has_more,
		next_cursor,
		event: DOMAIN_LIST_EVENT.into(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_query;

	#[test]
	fn query_validation() {
		let params = |query: &str| validate(&parse_query::<DomainQuery>(query).unwrap());
		let ok = params("page=2&limit=20&status=active&q=ex").unwrap();
		assert_eq!(
			(ok.page, ok.limit, ok.status),
			(2.0, 20.0, Some(DomainStatus::Active))
		);
		let defaults = params("").unwrap();
		assert_eq!(
			(defaults.page, defaults.limit, defaults.status),
			(1.0, 10.0, None)
		);
		// `+value`: hex, white space and exponents are numbers.
		assert_eq!(params("limit=0x5").unwrap().limit, 5.0);
		assert_eq!(params("limit=%201").unwrap().limit, 1.0);
		assert_eq!(params("limit=1e1").unwrap().limit, 10.0);
		// A repeated key keeps its last value.
		assert_eq!(params("limit=1&limit=2").unwrap().limit, 2.0);
		// Range errors are `property` errors at `/`.
		for bad in [
			"page=0",
			"limit=0",
			"limit=101",
			"page=-1",
			"limit=Infinity",
			"limit=%20",
		] {
			let error = params(bad).unwrap_err();
			assert_eq!(error.status, 422, "{bad}");
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/", "{bad}");
			assert!(
				error
					.body
					.why
					.as_deref()
					.unwrap()
					.starts_with("The property "),
				"{bad}"
			);
		}
		// Type errors are `query` errors at the field, all of them.
		let error = params("page=x&limit=&status=gone").unwrap_err();
		let paths: Vec<_> = error
			.body
			.errors
			.as_ref()
			.unwrap()
			.iter()
			.map(|e| e.path.as_str())
			.collect();
		assert_eq!(paths, ["/page", "/limit", "/status"]);
		assert!(error.body.why.as_deref().unwrap().starts_with("The query "));
		assert_eq!(params("status=").unwrap_err().status, 422);
		assert_eq!(
			params(&format!("cursor={}", "a".repeat(513)))
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(js_number(1.0).to_string(), "1");
		assert_eq!(js_number(1.5).to_string(), "1.5");
	}
}
