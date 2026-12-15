//! Startup program routes: the admin review API, ported from
//! `routes/admin/startup-applications/startup-applications.route.ts`, and the
//! public form endpoint from `routes/landing/startup-application.route.ts`
//! (controllers in `startup-application.controllers.ts`).
//!
//! Changes from TS:
//! - The list applied only its first filter (`filters[0]`), so `status` plus
//!   `q` ignored `q`; both now apply. `q` is escaped for `ILIKE`, and an
//!   unknown `status` matches nothing instead of failing the enum cast (500).
//! - A review reads the previous status under a row lock in the same
//!   transaction as the update and its audit row, so two concurrent
//!   approvals cannot both publish `STARTUP_APPLICATION_APPROVED`.
//! - The public form's minimum lengths apply after trimming (`validate.rs`),
//!   and its email is trimmed before the format check (TS answered 422 for
//!   `" a@b.co "`; the trimmed, lowercased address is stored).
//! - The public form had only the global rate limit and stored every
//!   submission. It now allows [`CREATE_LIMIT`] per client IP, and a second
//!   application while one from the same email is pending is a 409.
//! - The admin list breaks `created_at` ties by `id`, so pages never repeat
//!   or skip a row.

mod db;
mod errors;
mod models;
mod validate;

use axum::{
	Json, Router,
	extract::{Path, State},
	response::{IntoResponse, Response},
	routing::{get, post},
};
use reloop_service::{
	ApiError, ApiResult, auth::AuthAdmin, bus::events, middleware::route_limit::RouteLimit,
};
use serde_json::json;
use sqlx::PgPool;
use utoipa::OpenApi;

use self::models::{
	ApplicationStatus, ApplicationsResponse, ApprovedEvent, CreateBody, CreateResponse,
	ListApplicationsQuery, ReviewBody, StartupApplication,
};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	extract::{JsonBody, QueryParams, contains_pattern, default_page},
	route_limit::{ClientIp, enforce},
	state::AppState,
};

/// Public applications per client IP: a founder applies once, maybe twice.
pub const CREATE_LIMIT: RouteLimit = RouteLimit {
	namespace: "startup-applications",
	max: 5,
	window_seconds: 3600,
};

/// The raw Redis key [`CREATE_LIMIT`] counts on.
fn create_limit_key(ip: &str) -> String {
	format!("rate-limit:mgmt:{}:{ip}", CREATE_LIMIT.namespace)
}

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(
	paths(
		list_applications,
		get_application,
		review_application,
		create_application
	),
	components(schemas(
		StartupApplication,
		ApplicationsResponse,
		ApplicationStatus,
		ReviewBody,
		CreateBody,
		CreateResponse
	))
)]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/startup-applications", get(list_applications))
		.route(
			"/v1/startup-applications/{id}",
			get(get_application).patch(review_application),
		)
		.route("/startup-applications", post(create_application))
}

/// List startup program applications
///
/// Platform admin only. Newest first; filter by `status` and a
/// case-insensitive match on email, company or full name.
#[utoipa::path(
	get,
	path = "/v1/startup-applications",
	tag = "Admin",
	operation_id = "getApiAdminV1Startup-applications",
	params(ListApplicationsQuery),
	responses(
		(status = 200, body = ApplicationsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_applications(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	QueryParams(query): QueryParams<ListApplicationsQuery>,
) -> ApiResult<Json<ApplicationsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let status = match query.status.as_deref().filter(|s| !s.is_empty()) {
		None => None,
		Some(value) => match ApplicationStatus::parse(value) {
			Some(status) => Some(status.as_str()),
			None => {
				return Ok(Json(ApplicationsResponse {
					items: Vec::new(),
					total: 0,
				}));
			}
		},
	};
	let pattern = query
		.q
		.as_deref()
		.filter(|q| !q.is_empty())
		.map(contains_pattern);
	let (items, total) = tokio::try_join!(
		db::list(&db, status, pattern.as_deref(), page.limit, page.offset),
		db::count(&db, status, pattern.as_deref()),
	)
	.map_err(ApiError::internal)?;
	Ok(Json(ApplicationsResponse { items, total }))
}

/// Get a startup program application
///
/// Platform admin only. One application with its review state.
#[utoipa::path(
	get,
	path = "/v1/startup-applications/{id}",
	tag = "Admin",
	operation_id = "getApiAdminV1Startup-applicationsById",
	params(("id" = String, Path)),
	responses(
		(status = 200, body = StartupApplication),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_application(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	Path(id): Path<String>,
) -> ApiResult<Json<StartupApplication>> {
	db::find(&db, &id)
		.await
		.map_err(ApiError::internal)?
		.map(Json)
		.ok_or_else(|| errors::application_not_found(&id))
}

/// A saved review, and whether it moved the application into `approved`.
#[derive(Debug)]
pub struct Reviewed {
	pub application: StartupApplication,
	pub newly_approved: bool,
}

/// `updateStartupApplicationController` without the publish: the review and
/// its audit row commit together, or not at all.
pub async fn review(
	db: &PgPool,
	id: &str,
	body: &ReviewBody,
	actor_user_id: &str,
) -> ApiResult<Reviewed> {
	let note = validate::review_note(body.review_note.as_deref())?;
	let mut tx = db.begin().await.map_err(ApiError::internal)?;
	let Some(previous) = db::lock_status(&mut tx, id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::application_not_found(id));
	};
	let Some(updated) = db::review(
		&mut tx,
		id,
		body.status.as_str(),
		note.as_deref(),
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?
	else {
		return Err(errors::application_not_found(id));
	};
	// Approval grants program credits downstream, so it must always be
	// attributable.
	AdminAuditEntry::new(
		actor_user_id,
		format!("startup_application.{}", body.status.as_str()),
		"startup_application",
	)
	.resource(id)
	.metadata(json!({
		"previousStatus": previous,
		"status": updated.status,
		"reviewNote": updated.review_note,
	}))
	.write(&mut *tx)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	let newly_approved = previous != "approved" && updated.status == "approved";
	Ok(Reviewed {
		application: updated,
		newly_approved,
	})
}

/// Review a startup program application
///
/// Platform admin only. Sets the status and review note and records the
/// review in the admin audit log. Moving an application into `approved`
/// queues the approval email (`startup.application.approved`); re-saving an
/// approved application does not send it again.
#[utoipa::path(
	patch,
	path = "/v1/startup-applications/{id}",
	tag = "Admin",
	operation_id = "patchApiAdminV1Startup-applicationsById",
	params(("id" = String, Path)),
	request_body = ReviewBody,
	responses(
		(status = 200, body = StartupApplication),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn review_application(
	AuthAdmin(ctx): AuthAdmin,
	State(state): State<AppState>,
	Path(id): Path<String>,
	JsonBody(body): JsonBody<ReviewBody>,
) -> ApiResult<Json<StartupApplication>> {
	let Reviewed {
		application,
		newly_approved,
	} = review(&state.db, &id, &body, &ctx.user_id).await?;

	// Fire-and-forget: the email service sends the approval email. A failed
	// publish leaves the approval saved.
	if newly_approved {
		let event = ApprovedEvent {
			application_id: application.id.clone(),
			email: application.email.clone(),
			full_name: application.full_name.clone(),
			company: application.company.clone(),
		};
		let msg_id = format!("startup-approved:{}", application.id);
		if let Err(error) = state
			.bus
			.publish_with_msg_id(events::STARTUP_APPLICATION_APPROVED, &event, &msg_id)
			.await
		{
			tracing::error!(
				error = %format!("{error:#}"),
				application_id = %application.id,
				"Failed to publish STARTUP_APPLICATION_APPROVED; approval saved but email not queued"
			);
		}
	}
	Ok(Json(application))
}

/// Submit a startup program application (no auth)
///
/// Public endpoint for the /startups marketing page, so visitors can apply
/// without signing up. Saves the application as `pending` for review.
#[utoipa::path(
	post,
	path = "/startup-applications",
	tag = "Public",
	operation_id = "postApiAdminStartup-applications",
	request_body = CreateBody,
	responses(
		(status = 200, body = CreateResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn create_application(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	JsonBody(body): JsonBody<CreateBody>,
) -> Result<Json<CreateResponse>, Response> {
	let app = validate::new_application(&body).map_err(IntoResponse::into_response)?;
	if let Some(ip) = ip.as_deref() {
		enforce(&state.redis, &create_limit_key(ip), &CREATE_LIMIT).await?;
	}
	insert_application(&state.db, &app)
		.await
		.map(Json)
		.map_err(IntoResponse::into_response)
}

/// Stores a new application unless one from the same email is pending.
async fn insert_application(
	db: &PgPool,
	app: &models::NewApplication,
) -> ApiResult<CreateResponse> {
	let mut tx = db.begin().await.map_err(ApiError::internal)?;
	db::lock_email(&mut tx, &app.email)
		.await
		.map_err(ApiError::internal)?;
	if db::pending_exists(&mut tx, &app.email)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::already_pending());
	}
	let id = format!("sap_{}", cuid2::create_id());
	let created = db::insert(&mut tx, &id, app, now_millis())
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(created)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_json;

	#[test]
	fn bodies_parse() {
		let body: ReviewBody = parse_json(br#"{"status":"approved","reviewNote":"ok"}"#).unwrap();
		assert_eq!(body.status, ApplicationStatus::Approved);
		assert_eq!(
			parse_json::<ReviewBody>(br#"{"status":"maybe"}"#)
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			parse_json::<CreateBody>(br#"{"email":"a@b.co"}"#)
				.unwrap_err()
				.status,
			422
		);
		assert_eq!(
			ApplicationStatus::parse("contacted"),
			Some(ApplicationStatus::Contacted)
		);
		assert_eq!(ApplicationStatus::parse("Contacted"), None);
	}

	#[test]
	fn create_limit_is_per_ip() {
		assert_eq!(
			create_limit_key("203.0.113.7"),
			"rate-limit:mgmt:startup-applications:203.0.113.7"
		);
		assert_eq!((CREATE_LIMIT.max, CREATE_LIMIT.window_seconds), (5, 3600));
	}

	#[test]
	fn approval_event_shape() {
		let event = ApprovedEvent {
			application_id: "sap_1".into(),
			email: "a@b.co".into(),
			full_name: "Ada".into(),
			company: "Acme".into(),
		};
		assert_eq!(
			serde_json::to_value(&event).unwrap(),
			json!({ "applicationId": "sap_1", "email": "a@b.co", "fullName": "Ada", "company": "Acme" })
		);
	}

	/// `admin-db.test.ts`: "startup application reviews are audited".
	/// Opt-in: `ADMIN_DB_TESTS=1 cargo test -p be-admin`.
	#[tokio::test]
	async fn reviews_are_audited() {
		crate::test_db::with_db(|fx| async move {
			let db = &fx.state.db;
			let admin = fx.new_user("startup_admin", "super-admin").await;
			let tag = &fx.tag;
			let app_id = format!("sap_{tag}");
			fx.track("startup_application", &app_id);
			let app = validate::new_application(&CreateBody {
				email: format!("{tag}-founder@example.test"),
				full_name: "Founder".into(),
				company: tag.clone(),
				website: None,
				role: None,
				monthly_volume: None,
				use_case: "testing the program".into(),
			})
			.unwrap();
			db::insert(
				&mut db.acquire().await.unwrap(),
				&app_id,
				&app,
				now_millis(),
			)
			.await
			.unwrap();
			// A second application from the same email waits for this one.
			assert_eq!(insert_application(db, &app).await.unwrap_err().status, 409);

			// Two forms sent at once from a new email store one application.
			let twin = models::NewApplication {
				email: format!("{tag}-twin@example.test"),
				..app.clone()
			};
			let (a, b) = tokio::join!(insert_application(db, &twin), insert_application(db, &twin));
			let created: Vec<_> = [&a, &b]
				.into_iter()
				.filter_map(|r| r.as_ref().ok())
				.collect();
			assert_eq!(created.len(), 1, "{a:?} {b:?}");
			fx.track("startup_application", &created[0].id);
			assert_eq!(
				[a, b].into_iter().find_map(Result::err).unwrap().status,
				409
			);

			let body = ReviewBody {
				status: ApplicationStatus::Rejected,
				review_note: Some("not a fit".into()),
			};
			let reviewed = review(db, &app_id, &body, &admin).await.unwrap();
			assert_eq!(reviewed.application.status, "rejected");
			assert!(!reviewed.newly_approved);
			let audit: Vec<(String, String)> = sqlx::query_as(
				"SELECT action, actor_user_id FROM admin_audit_log WHERE resource_id = $1",
			)
			.bind(&app_id)
			.fetch_all(db)
			.await
			.unwrap();
			assert_eq!(
				audit,
				vec![("startup_application.rejected".to_string(), admin.clone())]
			);

			let approve = ReviewBody {
				status: ApplicationStatus::Approved,
				review_note: None,
			};
			assert!(
				review(db, &app_id, &approve, &admin)
					.await
					.unwrap()
					.newly_approved
			);
			assert!(
				!review(db, &app_id, &approve, &admin)
					.await
					.unwrap()
					.newly_approved
			);

			// A failed audit write rolls the review back.
			let ghost = fx.ghost().0.user_id;
			assert!(review(db, &app_id, &body, &ghost).await.is_err());
			let status: String =
				sqlx::query_scalar("SELECT status::text FROM startup_application WHERE id = $1")
					.bind(&app_id)
					.fetch_one(db)
					.await
					.unwrap();
			assert_eq!(status, "approved");
		})
		.await;
	}
}
