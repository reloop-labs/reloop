//! The route table and the OpenAPI document. `AppState` is in `state.rs`.

use axum::{
	Router,
	routing::{get, patch, post},
};
use reloop_service::openapi::ApiKeySecurity;
use utoipa::{
	Modify, OpenApi,
	openapi::security::{ApiKey, ApiKeyValue, SecurityScheme},
};

use crate::{routes, state::AppState};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/credits";

/// The `cookieAuth` scheme the TS document declared (better-auth session).
struct CookieSecurity;

impl Modify for CookieSecurity {
	fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
		let components = openapi.components.get_or_insert_with(Default::default);
		components.add_security_scheme(
			"cookieAuth",
			SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(
				"better-auth.session_token",
			))),
		);
	}
}

#[derive(OpenApi)]
#[openapi(
	info(title = "Credits Service"),
	paths(
		routes::credits::get_usage::get_usage,
		routes::credits::get_plan::get_plan,
		routes::credits::list_org_plans::list_org_plans,
		routes::credits::list_transactions::list_transactions,
		routes::credits::topup::topup,
		routes::billing::checkout::create_checkout,
		routes::billing::credits_checkout::create_credits_checkout,
		routes::billing::portal::create_portal,
		routes::billing::periods::list_periods,
		routes::billing::patch_plan::patch_org_plan,
		routes::webhooks::polar::polar_webhook,
	),
	modifiers(&ApiKeySecurity, &CookieSecurity),
	tags((name = "Credits"), (name = "Billing"))
)]
struct ApiDoc;

/// The OpenAPI document, with paths under [`PREFIX`].
pub fn openapi() -> utoipa::openapi::OpenApi {
	let mut spec = ApiDoc::openapi();
	spec.info.version = routes::landing::VERSION.to_string();
	spec.paths.paths = std::mem::take(&mut spec.paths.paths)
		.into_iter()
		.map(|(path, item)| (format!("{PREFIX}{path}"), item))
		.collect();
	spec
}

/// All routes, relative to [`PREFIX`].
pub fn router() -> Router<AppState> {
	use routes::{billing, credits, landing, webhooks};

	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		// Credits (routes/credits/*).
		.route("/v1/usage", get(credits::get_usage::get_usage))
		.route("/v1/plan", get(credits::get_plan::get_plan))
		.route(
			"/v1/org-plans",
			get(credits::list_org_plans::list_org_plans),
		)
		.route(
			"/v1/transactions",
			get(credits::list_transactions::list_transactions),
		)
		.route("/v1/topup", post(credits::topup::topup))
		// Billing (routes/billing/*).
		.route(
			"/v1/billing/checkout",
			post(billing::checkout::create_checkout),
		)
		.route(
			"/v1/billing/credits/checkout",
			post(billing::credits_checkout::create_credits_checkout),
		)
		.route("/v1/billing/portal", post(billing::portal::create_portal))
		.route("/v1/billing/periods", get(billing::periods::list_periods))
		.route(
			"/v1/billing/admin/organizations/{organizationId}/plan",
			patch(billing::patch_plan::patch_org_plan),
		)
		.route("/v1/webhooks/polar", post(webhooks::polar::polar_webhook))
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn openapi_has_every_route_with_elysia_operation_ids() {
		let spec = openapi();
		let ids: Vec<String> = spec
			.paths
			.paths
			.values()
			.flat_map(|item| {
				[&item.get, &item.post, &item.patch]
					.into_iter()
					.flatten()
					.filter_map(|op| op.operation_id.clone())
			})
			.collect();
		for id in [
			"getApiCreditsV1Usage",
			"getApiCreditsV1Plan",
			"getApiCreditsV1Org-plans",
			"getApiCreditsV1Transactions",
			"postApiCreditsV1Topup",
			"postApiCreditsV1BillingCheckout",
			"postApiCreditsV1BillingCreditsCheckout",
			"postApiCreditsV1BillingPortal",
			"getApiCreditsV1BillingPeriods",
			"patchApiCreditsV1BillingAdminOrganizationsByOrganizationIdPlan",
			"postApiCreditsV1WebhooksPolar",
		] {
			assert!(ids.iter().any(|i| i == id), "missing {id}: {ids:?}");
		}
		assert_eq!(ids.len(), 11);
		for item in spec.paths.paths.values() {
			for op in [&item.get, &item.post, &item.patch].into_iter().flatten() {
				assert!(
					op.summary.is_some() && op.description.is_some(),
					"{:?}",
					op.operation_id
				);
			}
		}
		assert!(spec.paths.paths.keys().all(|p| p.starts_with(PREFIX)));
	}
}
