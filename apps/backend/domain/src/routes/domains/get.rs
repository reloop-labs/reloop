//! `GET /v1/{domain_id}` (TS: `routes/domain/get-domain/*`).

use axum::{
	Json,
	extract::{Path, State},
};
use reloop_send::domain_age_cap::{
	get_domain_age_days, get_domain_initial_daily_cap, get_registrar_creation_date, parse_js_date,
	resolve_effective_daily_cap,
};
use reloop_service::{
	ApiError, ApiResult,
	auth::Auth,
	billing::{iso, utc_day_start},
};

use super::{db, models::DomainResponse};
use crate::{
	errors,
	shared::{
		ensure_records::{RecordOwner, ensure_tracking_cname_record},
		rows::{DomainWithRecords, find_domain_with_records, now},
	},
	state::AppState,
};

/// `DOMAIN_GET_WEBHOOK_EVENT.id`.
pub const DOMAIN_GET_EVENT: &str = "domain.get";

/// Retrieve Domain
///
/// Retrieves a domain by its ID
#[utoipa::path(
	get,
	path = "/v1/{domain_id}",
	tag = "Domains",
	operation_id = "getApiDomainV1ByDomain_id",
	params(("domain_id" = String, Path)),
	responses(
		(status = 200, body = DomainResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn get_domain(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	Path(domain_id): Path<String>,
) -> ApiResult<Json<DomainResponse>> {
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	get_domain_controller(&state, &organization_id, &domain_id)
		.await
		.map(Json)
		.inspect_err(|_| tracing::error!("Error getting domain"))
}

async fn find(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<Option<DomainWithRecords>> {
	find_domain_with_records(&state.db, domain_id, organization_id)
		.await
		.map_err(ApiError::internal)
}

/// `getDomainController`.
pub async fn get_domain_controller(
	state: &AppState,
	organization_id: &str,
	domain_id: &str,
) -> ApiResult<DomainResponse> {
	let Some(mut result) = find(state, domain_id, organization_id).await? else {
		tracing::warn!("Domain not found");
		return Err(errors::domain::domain_not_found(domain_id));
	};

	// Backfill the click/open tracking CNAME so Configuration and DNS
	// Records always show the record users need to add.
	if result.domain.is_click_tracking_enabled || result.domain.is_open_tracking_enabled {
		ensure_tracking_cname_record(
			&state.db,
			&state.config,
			RecordOwner {
				domain_id,
				organization_id,
				user_id: &result.domain.user_id,
				domain: &result.domain.domain,
			},
			Some(&result.domain.tracking_subdomain),
		)
		.await
		.map_err(ApiError::internal)?;
		result = find(state, domain_id, organization_id)
			.await?
			.ok_or_else(|| errors::domain::domain_not_found(domain_id))?;
	}

	let row = &result.domain;
	let now_at = now();

	// Registrar age (captured at creation) for the warmup cap: the stored
	// value first, live RDAP only when the domain predates capture.
	let registrar_created_at: Option<String> = match row.registered_at {
		Some(stored) => Some(iso(stored)),
		None => get_registrar_creation_date(&row.domain).await,
	};
	let registrar_date = registrar_created_at.as_deref().and_then(parse_js_date);
	let age_days = match &registrar_created_at {
		Some(_) => registrar_date
			.map(|at| get_domain_age_days(at.naive_utc(), now_at))
			.unwrap_or(0),
		None => get_domain_age_days(row.created_at, now_at),
	};
	let age_cap = get_domain_initial_daily_cap(age_days);
	let override_cap = row.daily_cap_override.map(i64::from);
	let daily_cap = resolve_effective_daily_cap(age_cap, override_cap);
	let sent_today = db::sent_since(&state.db, &row.id, utc_day_start(now_at))
		.await
		.map_err(ApiError::internal)?;
	let remaining = daily_cap.map(|cap| (cap - sent_today).max(0));
	let source = if override_cap.is_some() {
		"override"
	} else if registrar_created_at.is_some() {
		"rdap"
	} else {
		"reloop"
	};

	tracing::info!("Domain fetched successfully");
	let mut body = DomainResponse::base(row, &result.dns_records).with_row_extras(row);
	body.registrar_created_at = Some(registrar_date.map(|at| iso(at.naive_utc())));
	body.age_days = Some(age_days);
	body.daily_cap = Some(daily_cap);
	body.daily_cap_override = Some(override_cap);
	body.sent_today = Some(sent_today);
	body.remaining = Some(remaining);
	body.source = Some(source.into());
	body.event = Some(DOMAIN_GET_EVENT.into());
	Ok(body)
}
