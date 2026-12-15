//! sending-ips routes, ported from `apps/backend/admin/src/routes/admin/`
//! `sending-ips/sending-ips.route.ts`, `sending-ips/sending-ips.controllers.ts`,
//! with the `@reloop/db` helpers they call (`sending-ip.ts`, `ip-warmup.ts`)
//! in [`db`] and [`warmup`].
//!
//! Every change runs in one transaction with its audit row
//! (`withAdminAudit`); the response is the IP as stored after the commit.

mod db;
mod errors;
mod models;
mod notify;
mod warmup;

use axum::{
	Json, Router,
	extract::{Path, State},
	routing::{get, post},
};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use serde_json::{Map, Value, json};
use utoipa::OpenApi;

use self::{
	models::{
		AssignSendingIpBody, CreateSendingIpBody, ListQuery, OrganizationSendingIpsResponse,
		SendingIpItem, SendingIpStatus, SendingIpsResponse, UpdateSendingIpBody, WarmupActionBody,
		WarmupOverflow,
	},
	warmup::{AssignRefusal, DEFAULT_WARMUP_SCHEDULE},
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	extract::{JsonBody, QueryParams, contains_pattern_untrimmed, default_page, js_len},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(paths(
	list_sending_ips,
	create_sending_ip,
	get_sending_ip,
	update_sending_ip,
	notify::notify_owner,
	assign_sending_ip,
	unassign_sending_ip,
	warmup_action,
	list_organization_sending_ips
))]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route(
			"/v1/sending-ips",
			get(list_sending_ips).post(create_sending_ip),
		)
		.route(
			"/v1/sending-ips/{sendingIpId}",
			get(get_sending_ip).patch(update_sending_ip),
		)
		.route(
			"/v1/sending-ips/{sendingIpId}/notify-owner",
			post(notify::notify_owner),
		)
		.route(
			"/v1/sending-ips/{sendingIpId}/assign",
			post(assign_sending_ip),
		)
		.route(
			"/v1/sending-ips/{sendingIpId}/unassign",
			post(unassign_sending_ip),
		)
		.route("/v1/sending-ips/{sendingIpId}/warmup", post(warmup_action))
		.route(
			"/v1/organizations/{organizationId}/sending-ips",
			get(list_organization_sending_ips),
		)
}

/// The IP as stored now (after a committed change).
async fn load_item(state: &AppState, sending_ip_id: &str) -> ApiResult<Json<SendingIpItem>> {
	db::get(&state.db, sending_ip_id)
		.await
		.map_err(ApiError::internal)?
		.map(|row| Json(row.into_item(now_millis())))
		.ok_or_else(|| errors::ip_not_found(sending_ip_id))
}

fn check_length(value: &str, path: &str, max: usize) -> ApiResult<()> {
	if (1..=max).contains(&js_len(value)) {
		Ok(())
	} else {
		Err(errors::length(path, max))
	}
}

/// Postgres `unique_violation`.
fn is_unique_violation(error: &sqlx::Error) -> bool {
	error
		.as_database_error()
		.and_then(|e| e.code())
		.is_some_and(|code| code == "23505")
}

/// List sending IP inventory
///
/// Every registered sending IP, newest first, with its active organization
/// assignment and warm-up progress. Filter by kind, status or assignment,
/// or search address and hostname. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/sending-ips",
	tag = "Admin",
	operation_id = "getApiAdminV1Sending-ips",
	params(ListQuery),
	responses(
		(status = 200, body = SendingIpsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_sending_ips(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	QueryParams(query): QueryParams<ListQuery>,
) -> ApiResult<Json<SendingIpsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let pattern = query
		.q
		.as_deref()
		.filter(|q| !q.is_empty())
		.map(contains_pattern_untrimmed);
	let filters = db::ListFilters {
		kind: query.kind,
		status: query.status,
		pattern: pattern.as_deref(),
		assigned: query.assigned,
	};
	let (total, rows) = tokio::try_join!(
		db::count(&state.db, &filters),
		db::list(&state.db, &filters, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;
	let now = now_millis();
	Ok(Json(SendingIpsResponse {
		items: rows.into_iter().map(|r| r.into_item(now)).collect(),
		total,
	}))
}

/// Register a sending IP
///
/// Adds an IPv4 or IPv6 address to the inventory as `shared` (pool) or
/// `dedicated` (assignable to one organization), with its PTR/EHLO
/// hostname. The insert and its audit entry commit together. Platform
/// admin only.
#[utoipa::path(
	post,
	path = "/v1/sending-ips",
	tag = "Admin",
	operation_id = "postApiAdminV1Sending-ips",
	request_body = CreateSendingIpBody,
	responses(
		(status = 200, body = SendingIpItem),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_sending_ip(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	JsonBody(body): JsonBody<CreateSendingIpBody>,
) -> ApiResult<Json<SendingIpItem>> {
	check_length(&body.address, "/address", 45)?;
	check_length(&body.hostname, "/hostname", 255)?;
	let address = warmup::parse_address(&body.address)
		.ok_or_else(|| errors::invalid_address(&body.address))?;
	let hostname = warmup::parse_hostname(&body.hostname).ok_or_else(errors::invalid_hostname)?;

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	if db::address_exists(&mut tx, &address)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::duplicate_address(&body.address));
	}
	let id = db::insert(
		&mut tx,
		&address,
		&hostname,
		body.kind,
		body.notes.as_deref(),
		now_millis(),
	)
	.await
	.map_err(|error| {
		// A concurrent registration of the same address won the unique index.
		if is_unique_violation(&error) {
			errors::duplicate_address(&body.address)
		} else {
			ApiError::internal(error)
		}
	})?;
	AdminAuditEntry::new(&ctx.user_id, "sending_ip.create", "sending_ip")
		.resource(&id)
		.metadata(json!({
			"address": address,
			"hostname": hostname,
			"kind": body.kind.as_str(),
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	load_item(&state, &id).await
}

/// Get a sending IP
///
/// One sending IP with its active assignment and warm-up progress.
/// Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/sending-ips/{sendingIpId}",
	tag = "Admin",
	operation_id = "getApiAdminV1Sending-ipsBySendingIpId",
	params(("sendingIpId" = String, Path)),
	responses(
		(status = 200, body = SendingIpItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_sending_ip(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
) -> ApiResult<Json<SendingIpItem>> {
	load_item(&state, &sending_ip_id).await
}

/// Update a sending IP
///
/// Change hostname, kind (shared or dedicated), status or notes. Kind cannot change while the IP is assigned to an organization.
#[utoipa::path(
	patch,
	path = "/v1/sending-ips/{sendingIpId}",
	tag = "Admin",
	operation_id = "patchApiAdminV1Sending-ipsBySendingIpId",
	params(("sendingIpId" = String, Path)),
	request_body = UpdateSendingIpBody,
	responses(
		(status = 200, body = SendingIpItem),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn update_sending_ip(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
	JsonBody(body): JsonBody<UpdateSendingIpBody>,
) -> ApiResult<Json<SendingIpItem>> {
	if let Some(hostname) = &body.hostname {
		check_length(hostname, "/hostname", 255)?;
	}

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let ip = db::lock_ip(&mut tx, &sending_ip_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::ip_not_found(&sending_ip_id))?;
	let hostname = match &body.hostname {
		Some(raw) => warmup::parse_hostname(raw).ok_or_else(errors::invalid_hostname)?,
		None => ip.hostname.clone(),
	};
	let kind_changed = body.kind.is_some_and(|k| k.as_str() != ip.kind);
	let deactivating = matches!(
		body.status,
		Some(SendingIpStatus::Retired | SendingIpStatus::Disabled)
	);
	if (kind_changed || deactivating)
		&& db::active_assignment(&mut tx, &sending_ip_id, false)
			.await
			.map_err(ApiError::internal)?
			.is_some()
	{
		return Err(errors::assigned());
	}
	let notes = match &body.notes {
		Some(notes) => notes.clone(),
		None => ip.notes.clone(),
	};
	db::update_ip(
		&mut tx,
		&sending_ip_id,
		&hostname,
		body.kind.map_or(ip.kind.as_str(), |k| k.as_str()),
		body.status.map_or(ip.status.as_str(), |s| s.as_str()),
		notes.as_deref(),
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?;

	let mut metadata = Map::new();
	if let Some(hostname) = &body.hostname {
		metadata.insert("hostname".into(), json!(hostname));
	}
	if let Some(kind) = body.kind {
		metadata.insert("kind".into(), json!(kind.as_str()));
	}
	if let Some(status) = body.status {
		metadata.insert("status".into(), json!(status.as_str()));
	}
	AdminAuditEntry::new(&ctx.user_id, "sending_ip.update", "sending_ip")
		.resource(&sending_ip_id)
		.metadata(Value::Object(metadata))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	load_item(&state, &sending_ip_id).await
}

/// Assign a dedicated IP to an organization
///
/// Assigns an active, unassigned dedicated IP to an organization within
/// its plan's `dedicatedIpCount` (unlimited when self-hosted) and starts
/// the 6-week warm-up (or leaves it pending with `startWarmup: false`).
/// The organization's first IP is always its primary. The assignment and
/// its audit entry commit together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/sending-ips/{sendingIpId}/assign",
	tag = "Admin",
	operation_id = "postApiAdminV1Sending-ipsBySendingIpIdAssign",
	params(("sendingIpId" = String, Path)),
	request_body = AssignSendingIpBody,
	responses(
		(status = 200, body = SendingIpItem),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn assign_sending_ip(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
	JsonBody(body): JsonBody<AssignSendingIpBody>,
) -> ApiResult<Json<SendingIpItem>> {
	let organization_id = body.organization_id.as_str();
	let refused =
		|refusal: AssignRefusal| errors::assign_refused(refusal, &sending_ip_id, organization_id);
	let now = now_millis();

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let ip = db::lock_ip(&mut tx, &sending_ip_id)
		.await
		.map_err(ApiError::internal)?;
	// Lock the organization too, so two concurrent assignments to it cannot
	// both pass the entitlement check.
	let org_exists = db::lock_organization(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let already_assigned = db::active_assignment(&mut tx, &sending_ip_id, false)
		.await
		.map_err(ApiError::internal)?
		.is_some();
	let entitlement = if reloop_service::billing::is_self_hosted() {
		None
	} else {
		Some(i64::from(
			db::dedicated_ip_count(&mut *tx, organization_id)
				.await
				.map_err(ApiError::internal)?
				.unwrap_or(0),
		))
	};
	let current = db::org_active_assignment_count(&mut tx, organization_id)
		.await
		.map_err(ApiError::internal)?;
	warmup::can_assign(
		ip.as_ref().map(|ip| (ip.kind.as_str(), ip.status.as_str())),
		already_assigned,
		org_exists,
		entitlement,
		current,
	)
	.map_err(refused)?;

	let is_primary = body.is_primary == Some(true) || current == 0;
	if is_primary {
		db::clear_primary(&mut tx, organization_id, now)
			.await
			.map_err(ApiError::internal)?;
	}
	let overflow = body.overflow.unwrap_or(WarmupOverflow::Shared).as_str();
	let (assignment_id, warmup_id) = db::insert_assignment(
		&mut tx,
		&db::NewAssignment {
			organization_id,
			sending_ip_id: &sending_ip_id,
			assigned_by_user_id: &ctx.user_id,
			is_primary,
			start_warmup: body.start_warmup != Some(false),
			overflow,
			schedule: &DEFAULT_WARMUP_SCHEDULE,
			now,
		},
	)
	.await
	.map_err(|error| {
		if is_unique_violation(&error) {
			refused(AssignRefusal::AlreadyAssigned)
		} else {
			ApiError::internal(error)
		}
	})?;
	AdminAuditEntry::new(&ctx.user_id, "sending_ip.assign", "sending_ip")
		.resource(&sending_ip_id)
		.organization(organization_id)
		.metadata(json!({
			"assignmentId": assignment_id,
			"warmupId": warmup_id,
			"isPrimary": is_primary,
			"overflow": overflow,
		}))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	load_item(&state, &sending_ip_id).await
}

/// Unassign a dedicated IP
///
/// Ends the IP's organization assignment and aborts an unfinished warm-up.
/// When it was the organization's primary IP, its oldest remaining IP
/// becomes primary. The change and its audit entry commit together.
/// Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/sending-ips/{sendingIpId}/unassign",
	tag = "Admin",
	operation_id = "postApiAdminV1Sending-ipsBySendingIpIdUnassign",
	params(("sendingIpId" = String, Path)),
	responses(
		(status = 200, body = SendingIpItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn unassign_sending_ip(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
) -> ApiResult<Json<SendingIpItem>> {
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	if !db::ip_exists(&mut tx, &sending_ip_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::ip_not_found(&sending_ip_id));
	}
	let assignment = db::active_assignment(&mut tx, &sending_ip_id, true)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_assigned(&sending_ip_id))?;
	db::end_assignment(&mut tx, &assignment, now_millis())
		.await
		.map_err(ApiError::internal)?;
	AdminAuditEntry::new(&ctx.user_id, "sending_ip.unassign", "sending_ip")
		.resource(&sending_ip_id)
		.organization(&assignment.organization_id)
		.metadata(json!({ "previousOrganizationId": assignment.organization_id }))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	load_item(&state, &sending_ip_id).await
}

/// Pause, resume, complete, or restart IP warmup
///
/// `pause` (active or pending), `resume` (paused or pending), `complete`
/// (anything but aborted) or `restart` (from day 1, today's counts reset)
/// the warm-up of the IP's active assignment. The change and its audit
/// entry commit together. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/sending-ips/{sendingIpId}/warmup",
	tag = "Admin",
	operation_id = "postApiAdminV1Sending-ipsBySendingIpIdWarmup",
	params(("sendingIpId" = String, Path)),
	request_body = WarmupActionBody,
	responses(
		(status = 200, body = SendingIpItem),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn warmup_action(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	Path(sending_ip_id): Path<String>,
	JsonBody(body): JsonBody<WarmupActionBody>,
) -> ApiResult<Json<SendingIpItem>> {
	let now = now_millis();
	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	let Some(assignment) = db::active_assignment(&mut tx, &sending_ip_id, true)
		.await
		.map_err(ApiError::internal)?
	else {
		let exists = db::ip_exists(&mut tx, &sending_ip_id)
			.await
			.map_err(ApiError::internal)?;
		return Err(if exists {
			errors::not_assigned(&sending_ip_id)
		} else {
			errors::ip_not_found(&sending_ip_id)
		});
	};
	let current = db::lock_warmup(&mut tx, &assignment.id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_assigned(&sending_ip_id))?;
	let change = warmup::apply_action(
		&current.status,
		current.started_at,
		current.completed_at,
		current.paused_at,
		body.action,
		now,
	)
	.ok_or_else(errors::invalid_action)?;
	db::apply_warmup_change(&mut tx, &current.id, &change, now)
		.await
		.map_err(ApiError::internal)?;
	AdminAuditEntry::new(
		&ctx.user_id,
		format!("sending_ip.warmup.{}", body.action.as_str()),
		"sending_ip",
	)
	.resource(&sending_ip_id)
	.organization(&assignment.organization_id)
	.metadata(json!({ "warmupId": current.id, "status": change.status }))
	.write(&mut *tx)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	load_item(&state, &sending_ip_id).await
}

/// List dedicated IPs assigned to an organization
///
/// The organization's active dedicated IPs (primary first) with warm-up
/// progress, and its plan's `dedicatedIpCount`. Platform admin only.
#[utoipa::path(
	get,
	path = "/v1/organizations/{organizationId}/sending-ips",
	tag = "Admin",
	operation_id = "getApiAdminV1OrganizationsByOrganizationIdSending-ips",
	params(("organizationId" = String, Path)),
	responses(
		(status = 200, body = OrganizationSendingIpsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_organization_sending_ips(
	State(state): State<AppState>,
	AuthAdmin(_ctx): AuthAdmin,
	Path(organization_id): Path<String>,
) -> ApiResult<Json<OrganizationSendingIpsResponse>> {
	let (plan, rows) = tokio::try_join!(
		db::dedicated_ip_count(&state.db, &organization_id),
		db::list_for_organization(&state.db, &organization_id),
	)
	.map_err(ApiError::internal)?;
	let now = now_millis();
	Ok(Json(OrganizationSendingIpsResponse {
		organization_id,
		dedicated_ip_count: i64::from(plan.unwrap_or(0)),
		assigned_count: rows.len(),
		items: rows.into_iter().map(|r| r.into_item(now)).collect(),
	}))
}

#[cfg(test)]
mod tests;
