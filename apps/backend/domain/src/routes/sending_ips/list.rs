//! `GET /v1/sending-ips` (TS: `routes/domain/list-sending-ips/*`, `@reloop/db`
//! `listOrganizationSendingIps` / `presentOrganizationSendingIps`).

use axum::{Json, extract::State};
use chrono::NaiveDateTime;
use reloop_service::{ApiError, ApiResult, auth::Auth};

use super::{
	db,
	models::{OrganizationSendingIp, OrganizationSendingIpRow, OrganizationSendingIpsResponse},
	warmup::warmup_progress_view,
};
use crate::{shared::rows, state::AppState};

/// List dedicated sending IPs
///
/// Returns dedicated sending IPs assigned to the active organization, including per-provider warmup progress.
#[utoipa::path(
	get,
	path = "/v1/sending-ips",
	tag = "Sending IPs",
	operation_id = "getApiDomainV1Sending-ips",
	responses(
		(status = 200, description = "Response for status 200", body = OrganizationSendingIpsResponse),
		(status = 403, description = "Response for status 403", body = super::models::UnauthorizedBody),
	),
	security(("apiKey" = [])),
)]
pub async fn list_sending_ips(
	Auth(ctx): Auth,
	State(state): State<AppState>,
) -> ApiResult<Json<OrganizationSendingIpsResponse>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	// listOrganizationSendingIps
	let dedicated_ip_count = db::dedicated_ip_count(&state.db, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let items = db::list_for_organization(&state.db, organization_id)
		.await
		.map_err(ApiError::internal)?;
	present(dedicated_ip_count.unwrap_or(0), items, rows::now()).map(Json)
}

/// `presentOrganizationSendingIps`.
fn present(
	dedicated_ip_count: i32,
	items: Vec<OrganizationSendingIpRow>,
	now: NaiveDateTime,
) -> ApiResult<OrganizationSendingIpsResponse> {
	let assigned_count = i64::try_from(items.len()).unwrap_or(i64::MAX);
	let items = items
		.into_iter()
		.map(|row| {
			let warmup = match row.warmup() {
				Some(warmup) => Some(
					warmup_progress_view(&warmup.snapshot().map_err(ApiError::internal)?, now)
						.into(),
				),
				None => None,
			};
			Ok(OrganizationSendingIp {
				id: row.id,
				address: row.address,
				hostname: row.hostname,
				is_primary: row.is_primary,
				assigned_at: row.assigned_at,
				warmup,
			})
		})
		.collect::<ApiResult<Vec<_>>>()?;
	Ok(OrganizationSendingIpsResponse {
		dedicated_ip_count: i64::from(dedicated_ip_count),
		assigned_count,
		items,
	})
}

#[cfg(test)]
mod tests {
	use axum::{body::Body, http::Request};
	use tower::ServiceExt;

	use super::*;
	use crate::{
		routes::sending_ips::warmup::{DEFAULT_WARMUP_SCHEDULE, utc_day_start},
		test_support,
	};

	#[tokio::test]
	async fn unauthenticated_is_rejected() {
		let state = test_support::test_state();
		let response = test_support::router(state)
			.oneshot(
				Request::get("/api/domain/v1/sending-ips")
					.body(Body::empty())
					.unwrap(),
			)
			.await
			.unwrap();
		// Without a credential the auth extractor answers before the
		// handler (401), or Redis being down fails closed.
		assert!(response.status().is_client_error() || response.status().is_server_error());
		assert_ne!(response.status(), 200);
	}

	#[tokio::test]
	async fn lists_the_organizations_assignments() {
		test_support::with_db(|fx| async move {
			let (org, _) = fx.new_org_with_owner("list").await;
			let db = &fx.state.db;

			// No plan row, no assignments.
			let empty = present(
				db::dedicated_ip_count(db, &org).await.unwrap().unwrap_or(0),
				db::list_for_organization(db, &org).await.unwrap(),
				rows::now(),
			)
			.unwrap();
			assert_eq!(
				serde_json::to_value(&empty).unwrap(),
				serde_json::json!({ "dedicatedIpCount": 0, "assignedCount": 0, "items": [] })
			);

			let now = rows::now();
			let mut ids = Vec::new();
			for (i, primary) in [(0, false), (1, true)] {
				let ip_id = format!("{}_sip{i}", fx.tag);
				sqlx::query(
					r#"INSERT INTO sending_ip (id, address, hostname, kind)
					VALUES ($1, $2, $3, 'dedicated')"#,
				)
				.bind(&ip_id)
				.bind(format!("198.19.{}.{}", rand::random::<u8>(), 10 + i))
				.bind(format!("mta{i}.test.reloop.sh"))
				.execute(db)
				.await
				.unwrap();
				let osi_id = format!("{}_osi{i}", fx.tag);
				sqlx::query(
					r#"INSERT INTO organization_sending_ip
						(id, organization_id, sending_ip_id, is_primary, assigned_at)
					VALUES ($1, $2, $3, $4, $5)"#,
				)
				.bind(&osi_id)
				.bind(&org)
				.bind(&ip_id)
				.bind(primary)
				.bind(now - chrono::Duration::days(1 - i))
				.execute(db)
				.await
				.unwrap();
				if primary {
					sqlx::query(
						r#"INSERT INTO ip_warmup (id, organization_sending_ip_id, sending_ip_id,
							organization_id, status, schedule, started_at, sent_today_by_provider,
							daily_window_start)
						VALUES ($1, $2, $3, $4, 'active', $5, $6, '{"gmail": 4}', $7)"#,
					)
					.bind(format!("{}_ipw{i}", fx.tag))
					.bind(&osi_id)
					.bind(&ip_id)
					.bind(&org)
					.bind(sqlx::types::Json(&*DEFAULT_WARMUP_SCHEDULE))
					.bind(now)
					.bind(utc_day_start(now))
					.execute(db)
					.await
					.unwrap();
				}
				ids.push(ip_id);
			}

			let body = serde_json::to_value(
				present(3, db::list_for_organization(db, &org).await.unwrap(), now).unwrap(),
			)
			.unwrap();
			assert_eq!(body["dedicatedIpCount"], 3);
			assert_eq!(body["assignedCount"], 2);
			// Primary first.
			assert_eq!(body["items"][0]["id"], ids[1].as_str());
			assert_eq!(body["items"][0]["isPrimary"], true);
			assert_eq!(body["items"][0]["warmup"]["day"], 1);
			assert_eq!(body["items"][0]["warmup"]["dailyCap"], 200);
			assert_eq!(body["items"][0]["warmup"]["sentToday"], 4);
			assert_eq!(body["items"][0]["warmup"]["overflow"], "shared");
			assert_eq!(body["items"][1]["id"], ids[0].as_str());
			assert_eq!(body["items"][1]["warmup"], serde_json::Value::Null);

			for ip_id in ids {
				for sql in [
					"DELETE FROM ip_warmup WHERE sending_ip_id = $1",
					"DELETE FROM organization_sending_ip WHERE sending_ip_id = $1",
					"DELETE FROM sending_ip WHERE id = $1",
				] {
					let _ = sqlx::query(sql).bind(&ip_id).execute(db).await;
				}
			}
		})
		.await;
	}
}
