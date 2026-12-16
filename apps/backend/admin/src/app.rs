//! The route table and the OpenAPI document. `AppState` is in `state.rs`.
//!
//! Each route group lives in `routes/<group>/` and exposes `router()` and
//! `Doc`; this file only merges them, so groups are ported without editing
//! it. The origin guard and CORS are layered over everything in `main.rs`.

use axum::{Router, routing::get};
use utoipa::OpenApi;

use crate::{routes, state::AppState};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/admin";

#[derive(OpenApi)]
#[openapi(
	info(title = "Admin Service"),
	tags((name = "Admin"), (name = "Support"), (name = "Public"))
)]
struct ApiDoc;

/// Every group's operations, in the TS registration order.
fn group_docs() -> Vec<utoipa::openapi::OpenApi> {
	use routes::*;
	vec![
		startup_applications::Doc::openapi(),
		overview::Doc::openapi(),
		search::Doc::openapi(),
		users::Doc::openapi(),
		organizations::Doc::openapi(),
		suspects::Doc::openapi(),
		suppressions::Doc::openapi(),
		spam::Doc::openapi(),
		abuse::Doc::openapi(),
		sending_ips::Doc::openapi(),
		domains::Doc::openapi(),
		credits::Doc::openapi(),
		emails::Doc::openapi(),
		inbound::Doc::openapi(),
		audit::Doc::openapi(),
		support::Doc::openapi(),
	]
}

/// The OpenAPI document, with paths under [`PREFIX`].
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	for doc in group_docs() {
		spec.merge(doc);
	}
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, item)| (format!("{PREFIX}{path}"), item))
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`]. Static segments win over `{param}`
/// in axum regardless of order (`/v1/support/conversations/me`,
/// `/v1/credits/topup`).
pub fn router() -> Router<AppState> {
	use routes::*;

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.merge(startup_applications::router())
		.merge(overview::router())
		.merge(search::router())
		.merge(users::router())
		.merge(organizations::router())
		.merge(suspects::router())
		.merge(suppressions::router())
		.merge(spam::router())
		.merge(abuse::router())
		.merge(sending_ips::router())
		.merge(domains::router())
		.merge(credits::router())
		.merge(emails::router())
		.merge(inbound::router())
		.merge(audit::router())
		.merge(support::router())
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use axum::{
		body::Body,
		http::{Request, StatusCode},
	};
	use tower::ServiceExt;

	use super::*;
	use crate::config::Config;

	/// The TS service's operationIds (Elysia's `toOperationId`); the public
	/// API reference and clients depend on them.
	const OPERATION_IDS: &[&str] = &[
		"getApiAdminV1Audit",
		"getApiAdminV1CreditsByOrganizationId",
		"postApiAdminV1CreditsTopup",
		"getApiAdminV1Domains",
		"patchApiAdminV1DomainsByDomainIdStatus",
		"postApiAdminV1DomainsByDomainIdBlock",
		"postApiAdminV1DomainsByDomainIdUnblock",
		"postApiAdminV1DomainsByDomainIdVerify",
		"patchApiAdminV1DomainsByDomainIdCap",
		"getApiAdminV1Emails",
		"getApiAdminV1EmailsByOrganization",
		"getApiAdminV1EmailsByEmailId",
		"getApiAdminV1EmailsByEmailIdAttachmentsByAttachmentIdDownload",
		"getApiAdminV1Inbound",
		"getApiAdminV1InboundByEmailId",
		"getApiAdminV1Organizations",
		"getApiAdminV1OrganizationsByOrganizationId",
		"patchApiAdminV1OrganizationsByOrganizationIdStatus",
		"postApiAdminV1OrganizationsByOrganizationIdConvert-plan",
		"postApiAdminV1OrganizationsByOrganizationIdDowngrade-plan",
		"patchApiAdminV1OrganizationsByOrganizationIdSuspect",
		"getApiAdminV1Overview",
		"getApiAdminV1OverviewAnalytics",
		"getApiAdminV1OverviewMetrics",
		"getApiAdminV1Search",
		"getApiAdminV1Sending-ips",
		"postApiAdminV1Sending-ips",
		"getApiAdminV1Sending-ipsBySendingIpId",
		"patchApiAdminV1Sending-ipsBySendingIpId",
		"postApiAdminV1Sending-ipsBySendingIpIdNotify-owner",
		"postApiAdminV1Sending-ipsBySendingIpIdAssign",
		"postApiAdminV1Sending-ipsBySendingIpIdUnassign",
		"postApiAdminV1Sending-ipsBySendingIpIdWarmup",
		"getApiAdminV1OrganizationsByOrganizationIdSending-ips",
		"getApiAdminV1SpamOrganizations",
		"getApiAdminV1SpamOrganizationsByOrganizationId",
		"postApiAdminV1SpamOrganizationsByOrganizationIdBlock",
		"postApiAdminV1SpamOrganizationsByOrganizationIdUnblock",
		"postApiAdminV1SpamCheck",
		"getApiAdminV1AbuseQueue",
		"getApiAdminV1AbuseEvents",
		"postApiAdminV1AbuseOrganizationsByOrganizationIdRestrict",
		"postApiAdminV1AbuseOrganizationsByOrganizationIdLift",
		"postApiAdminV1AbuseEventsByEventIdDismiss",
		"getApiAdminV1Startup-applications",
		"getApiAdminV1Startup-applicationsById",
		"patchApiAdminV1Startup-applicationsById",
		"postApiAdminStartup-applications",
		"getApiAdminV1Suppressions",
		"postApiAdminV1SuppressionsByContactIdRemove",
		"getApiAdminV1Suspects",
		"getApiAdminV1Users",
		"getApiAdminV1UsersByUserId",
		"patchApiAdminV1UsersByUserIdSuspect",
		"getApiAdminV1SupportUnread-count",
		"getApiAdminV1SupportRestriction",
		"postApiAdminV1SupportConversations",
		"getApiAdminV1SupportConversationsMe",
		"getApiAdminV1SupportConversations",
		"getApiAdminV1SupportConversationsByConversationId",
		"getApiAdminV1SupportConversationsByConversationIdMessages",
		"postApiAdminV1SupportConversationsByConversationIdRead",
		"postApiAdminV1SupportConversationsByConversationIdMessages",
		"patchApiAdminV1SupportConversationsByConversationId",
	];

	#[test]
	fn openapi_has_every_route_with_elysia_operation_ids() {
		let spec = openapi();
		let mut ids = Vec::new();
		for item in spec.paths.paths.values() {
			for op in [&item.get, &item.post, &item.put, &item.patch, &item.delete]
				.into_iter()
				.flatten()
			{
				assert!(
					op.summary.is_some() && op.description.is_some(),
					"{:?} needs a summary and a description",
					op.operation_id
				);
				ids.extend(op.operation_id.clone());
			}
		}
		for id in OPERATION_IDS {
			assert!(ids.iter().any(|i| i == id), "missing {id}");
		}
		assert_eq!(
			ids.len(),
			OPERATION_IDS.len(),
			"unexpected operations: {ids:?}"
		);
		assert!(spec.paths.paths.keys().all(|p| p.starts_with(PREFIX)));
	}

	async fn call(request: Request<Body>) -> (StatusCode, serde_json::Value) {
		let state = crate::build_state(Arc::new(Config::from_env())).unwrap();
		let app = crate::app_router(&state);
		let app = reloop_service::server::build(
			PREFIX,
			app,
			reloop_service::middleware::rate_limit::RateLimit::from_env(
				reloop_service::cache::Redis::open("redis://127.0.0.1:1").unwrap(),
			),
			state,
		);
		let response = app.oneshot(request).await.unwrap();
		let status = response.status();
		let body = axum::body::to_bytes(response.into_body(), usize::MAX)
			.await
			.unwrap();
		(status, serde_json::from_slice(&body).unwrap_or_default())
	}

	#[tokio::test]
	async fn admin_routes_need_a_platform_admin() {
		let (status, body) = call(
			Request::get("/api/admin/v1/audit")
				.header("user-agent", "test")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(body["message"], "Unauthorized access");
		assert_eq!(body["why"], "Platform admin privileges are required");
	}

	#[tokio::test]
	async fn overview_metrics_need_a_platform_admin() {
		let (status, body) = call(
			Request::get("/api/admin/v1/overview/metrics?range=7d")
				.header("user-agent", "test")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(body["why"], "Platform admin privileges are required");
	}

	#[tokio::test]
	async fn support_routes_need_a_session() {
		let (status, body) = call(
			Request::get("/api/admin/v1/support/unread-count")
				.header("user-agent", "test")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(
			body["why"],
			"A signed-in session is required for support chat"
		);
	}

	#[tokio::test]
	async fn the_restriction_status_needs_a_session() {
		let (status, body) = call(
			Request::get("/api/admin/v1/support/restriction")
				.header("user-agent", "test")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(
			body["why"],
			"A signed-in session is required for support chat"
		);
	}

	#[tokio::test]
	async fn abuse_routes_need_a_platform_admin() {
		let (status, body) = call(
			Request::get("/api/admin/v1/abuse/queue")
				.header("user-agent", "test")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(body["why"], "Platform admin privileges are required");
	}

	#[tokio::test]
	async fn forged_admin_posts_are_blocked_before_auth() {
		let (status, body) = call(
			Request::post("/api/admin/v1/credits/topup")
				.header("user-agent", "test")
				.header("origin", "https://evil.example")
				.body(Body::empty())
				.unwrap(),
		)
		.await;
		assert_eq!(status, StatusCode::FORBIDDEN);
		assert_eq!(body["message"], "Cross-site request blocked");
	}
}
