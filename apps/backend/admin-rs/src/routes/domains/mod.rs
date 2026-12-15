//! domains routes, ported from `apps/backend/admin/src/routes/admin/`
//! `domains/domains.route.ts`, `domains/domains.controllers.ts`.
//!
//! Every change locks the live domain row, then writes the change and its
//! audit row in one transaction.

mod db;
mod models;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::{get, patch, post},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin, bus::events, error::ApiFieldError};
use serde_json::{Map, Value, json};
use utoipa::OpenApi;

use self::models::{
	BlockDomainBody, DomainsResponse, ListQuery, UpdateDomainCapBody, UpdateDomainStatusBody,
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	extract::{JsonBody, QueryParams, contains_pattern_untrimmed, default_page, js_len},
	models::{SuccessResponse, iso},
	state::AppState,
};

/// The largest `dailyCapOverride`.
const MAX_CAP: f64 = 1_000_000.0;

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_domains,
	update_domain_status,
	block_domain,
	unblock_domain,
	verify_domain,
	update_domain_cap
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/domains", get(list_domains))
		.route("/v1/domains/{domainId}/status", patch(update_domain_status))
		.route("/v1/domains/{domainId}/block", post(block_domain))
		.route("/v1/domains/{domainId}/unblock", post(unblock_domain))
		.route("/v1/domains/{domainId}/verify", post(verify_domain))
		.route("/v1/domains/{domainId}/cap", patch(update_domain_cap))
}

fn domain_not_found(domain_id: &str) -> ApiError {
	ApiError::new(404, "Domain not found")
		.why(format!("No domain with id {domain_id}"))
		.fix("Check the domain id and try again")
}

fn field_error(path: &str, message: &str) -> ApiError {
	ApiError::validation(
		"request body",
		vec![ApiFieldError {
			path: path.into(),
			message: message.into(),
		}],
	)
}

/// A JSON object without the `None` entries (`JSON.stringify` drops
/// `undefined`).
fn metadata(entries: Vec<(&str, Option<Value>)>) -> Value {
	Value::Object(
		entries
			.into_iter()
			.filter_map(|(key, value)| value.map(|v| (key.to_string(), v)))
			.collect::<Map<_, _>>(),
	)
}

async fn lock_or_404(tx: &mut sqlx::PgConnection, domain_id: &str) -> ApiResult<db::LockedDomain> {
	db::lock_live_domain(tx, domain_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| domain_not_found(domain_id))
}

/// List all domains
///
/// Live (not deleted) domains across organizations, newest first, with
/// their sending-block state. Filter by `status` or search by name.
/// Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/domains",
	tag = "Admin",
	operation_id = "getApiAdminV1Domains",
	params(ListQuery),
	responses(
		(status = 200, body = DomainsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_domains(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<DomainsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let pattern = query
		.q
		.as_deref()
		.filter(|q| !q.is_empty())
		.map(contains_pattern_untrimmed);
	let (total, items) = tokio::try_join!(
		db::count(&state.db, query.status, pattern.as_deref()),
		db::list(
			&state.db,
			query.status,
			pattern.as_deref(),
			page.limit,
			page.offset
		),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(DomainsResponse { items, total }))
}

/// Update domain status
///
/// Sets the domain's status directly (audited as `domain.<status>`). The
/// change and its audit entry commit together. Platform admin only.
#[utoipa::path(
	patch,
	path = "/v1/domains/{domainId}/status",
	tag = "Admin",
	operation_id = "patchApiAdminV1DomainsByDomainIdStatus",
	params(("domainId" = String, Path)),
	request_body = UpdateDomainStatusBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_domain_status(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(domain_id): Path<String>,
	JsonBody(body): JsonBody<UpdateDomainStatusBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let existing = lock_or_404(&mut tx, &domain_id).await?;
	db::set_status(&mut tx, &domain_id, body.status, now_millis())
		.await
		.map_err(ApiError::internal)?;
	AdminAuditEntry::new(
		&ctx.user_id,
		format!("domain.{}", body.status.as_str()),
		"domain",
	)
	.resource(&domain_id)
	.organization(&existing.organization_id)
	.metadata(metadata(vec![
		("previousStatus", Some(json!(existing.status))),
		("domain", Some(json!(existing.domain))),
		("reason", body.reason.map(Value::from)),
	]))
	.write(&mut *tx)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(Json(SuccessResponse::OK))
}

/// `setDomainSendingBlockController`: `Some(message)` blocks, `None` lifts.
async fn set_sending_block(
	state: &AppState,
	actor_user_id: &str,
	domain_id: &str,
	message: Option<&str>,
) -> ApiResult<SuccessResponse> {
	let trimmed = message.map(str::trim).filter(|m| !m.is_empty());
	if message.is_some() && trimmed.is_none() {
		return Err(ApiError::new(400, "Block message is required")
			.why("The message was empty")
			.fix("Tell the customer why sending is blocked"));
	}
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let existing = lock_or_404(&mut tx, domain_id).await?;
	db::set_sending_block(&mut tx, domain_id, trimmed, now_millis())
		.await
		.map_err(ApiError::internal)?;
	let action = if trimmed.is_some() {
		"domain.sending_blocked"
	} else {
		"domain.sending_unblocked"
	};
	AdminAuditEntry::new(actor_user_id, action, "domain")
		.resource(domain_id)
		.organization(&existing.organization_id)
		.metadata(json!({
			"domain": existing.domain,
			"message": trimmed,
			"previousMessage": existing.sending_blocked_message,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(SuccessResponse::OK)
}

/// Block a domain from sending, with a customer-facing message
///
/// Stops all sending from the domain and shows `message` to the customer.
/// The change and its audit entry commit together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/domains/{domainId}/block",
	tag = "Admin",
	operation_id = "postApiAdminV1DomainsByDomainIdBlock",
	params(("domainId" = String, Path)),
	request_body = BlockDomainBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn block_domain(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(domain_id): Path<String>,
	JsonBody(body): JsonBody<BlockDomainBody>,
) -> ApiResult<Json<SuccessResponse>> {
	if !(1..=500).contains(&js_len(&body.message)) {
		return Err(field_error(
			"/message",
			"must be between 1 and 500 characters",
		));
	}
	set_sending_block(&state, &ctx.user_id, &domain_id, Some(&body.message))
		.await
		.map(Json)
}

/// Lift a domain sending block
///
/// Clears an admin sending block so the domain can send again. The change
/// and its audit entry commit together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/domains/{domainId}/unblock",
	tag = "Admin",
	operation_id = "postApiAdminV1DomainsByDomainIdUnblock",
	params(("domainId" = String, Path)),
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn unblock_domain(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(domain_id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	set_sending_block(&state, &ctx.user_id, &domain_id, None)
		.await
		.map(Json)
}

/// Reverify domain DNS
///
/// Sets the domain and its DNS records to `verifying` and queues a DNS
/// re-check (`domain.dns_reverification.requested`). The status change,
/// audit entry and queued request commit together: if the request cannot
/// be queued nothing changes and the answer is 503. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/domains/{domainId}/verify",
	tag = "Admin",
	operation_id = "postApiAdminV1DomainsByDomainIdVerify",
	params(("domainId" = String, Path)),
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 503, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn verify_domain(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(domain_id): Path<String>,
) -> ApiResult<Json<SuccessResponse>> {
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let existing = lock_or_404(&mut tx, &domain_id).await?;

	// Status change, audit row and the queued re-verification commit
	// together. The publish runs last inside the transaction, so a NATS
	// failure rolls the status and the audit row back. The worker's own
	// update of this row waits on our row lock, so it cannot see the domain
	// before "verifying" commits.
	let queued: anyhow::Result<()> = async {
		let now = now_millis();
		db::mark_verifying(&mut tx, &domain_id, now).await?;
		AdminAuditEntry::new(&ctx.user_id, "domain.reverify", "domain")
			.resource(&domain_id)
			.organization(&existing.organization_id)
			.metadata(json!({
				"previousStatus": existing.status,
				"domain": existing.domain,
			}))
			.write(&mut *tx)
			.await?;
		state
			.bus
			.publish(
				events::DOMAIN_DNS_REVERIFICATION_REQUESTED,
				&json!({
					"domainId": domain_id,
					"organizationId": existing.organization_id,
					"domain": existing.domain,
					"triggeredAt": iso(&now),
				}),
			)
			.await?;
		Ok(())
	}
	.await;
	let committed = match queued {
		Ok(()) => tx.commit().await.map_err(anyhow::Error::from),
		Err(error) => Err(error),
	};
	if let Err(error) = committed {
		// Keep the broker's error text in the logs, not in the response.
		tracing::error!(domain_id = %domain_id, error = %format!("{error:#}"), "[admin] domain re-verification not queued");
		return Err(ApiError::new(503, "Failed to enqueue domain verification")
			.why("The verification request could not be queued; nothing was changed")
			.fix(
				"Retry in a moment. If this keeps happening, check the worker/NATS connectivity.",
			));
	}
	Ok(Json(SuccessResponse::OK))
}

/// Set or clear domain daily-cap override
///
/// `dailyCapOverride` is an integer from 1 to 1,000,000, or `null` to
/// restore the automatic caps. The change and its audit entry commit
/// together. Platform admin only.
#[utoipa::path(
	patch,
	path = "/v1/domains/{domainId}/cap",
	tag = "Admin",
	operation_id = "patchApiAdminV1DomainsByDomainIdCap",
	params(("domainId" = String, Path)),
	request_body = UpdateDomainCapBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_domain_cap(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(domain_id): Path<String>,
	JsonBody(body): JsonBody<UpdateDomainCapBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let cap = parse_cap(body.daily_cap_override)?;
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let existing = lock_or_404(&mut tx, &domain_id).await?;
	db::set_cap_override(&mut tx, &domain_id, cap, now_millis())
		.await
		.map_err(ApiError::internal)?;
	let action = if cap.is_none() {
		"domain.cap_override_cleared"
	} else {
		"domain.cap_override_set"
	};
	AdminAuditEntry::new(&ctx.user_id, action, "domain")
		.resource(&domain_id)
		.organization(&existing.organization_id)
		.metadata(metadata(vec![
			("previousOverride", Some(json!(existing.daily_cap_override))),
			("dailyCapOverride", Some(json!(cap))),
			("domain", Some(json!(existing.domain))),
			("reason", body.reason.map(Value::from)),
		]))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(Json(SuccessResponse::OK))
}

/// The schema range (422), then the controller's integer rule (400).
fn parse_cap(value: Option<f64>) -> ApiResult<Option<i32>> {
	let Some(value) = value else {
		return Ok(None);
	};
	if !(1.0..=MAX_CAP).contains(&value) {
		return Err(field_error(
			"/dailyCapOverride",
			"must be between 1 and 1000000, or null",
		));
	}
	if value.fract() != 0.0 {
		return Err(ApiError::new(400, "Invalid daily cap override")
			.why(format!("Got {value}"))
			.fix("Pass an integer between 1 and 1000000, or null to restore automatic caps"));
	}
	Ok(Some(value as i32))
}

#[cfg(test)]
mod tests;
