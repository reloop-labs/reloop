//! The route table and the OpenAPI document. `AppState` is in `state.rs`.

use axum::{
	Router,
	extract::DefaultBodyLimit,
	routing::{get, patch, post},
};
use reloop_service::openapi::ApiKeySecurity;
use utoipa::OpenApi;

use crate::{
	models::{
		AudienceType, AudienceTypeDoc, CampaignListResponse, CampaignResponse, CampaignStatusDoc,
		ClickedLink, CreateCampaignBody, DeleteCampaignResponse, RecipientCounts,
		RecipientListResponse, RecipientResponse, RecipientStatusDoc, ScheduleBody,
		SuccessResponse, TestSendBody, UpdateCampaignBody,
	},
	routes,
	state::AppState,
	validate::LARGE_BODY_LIMIT,
};

/// Every route is served under this prefix.
pub const PREFIX: &str = "/api/campaigns";

#[derive(OpenApi)]
#[openapi(
	info(title = "Campaigns Service"),
	paths(
		routes::campaign::create::create_campaign,
		routes::campaign::list::list_campaigns,
		routes::campaign::get::get_campaign,
		routes::campaign::update::update_campaign,
		routes::campaign::send::send_campaign,
		routes::campaign::resume::resume_campaign,
		routes::campaign::schedule::schedule_campaign,
		routes::campaign::unschedule::unschedule_campaign,
		routes::campaign::cancel::cancel_campaign,
		routes::campaign::duplicate::duplicate_campaign,
		routes::campaign::delete::delete_campaign,
		routes::campaign::test_send::test_campaign,
		routes::campaign::recipients::list_recipients,
	),
	components(schemas(
		AudienceType,
		AudienceTypeDoc,
		CampaignStatusDoc,
		RecipientStatusDoc,
		CampaignResponse,
		CampaignListResponse,
		CreateCampaignBody,
		UpdateCampaignBody,
		ScheduleBody,
		TestSendBody,
		DeleteCampaignResponse,
		SuccessResponse,
		RecipientResponse,
		RecipientListResponse,
		RecipientCounts,
		ClickedLink,
	)),
	modifiers(&ApiKeySecurity),
	tags((name = "Campaigns"))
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
	use routes::{campaign as c, landing};

	// Create and update carry up to 50,000 CSV addresses plus the content.
	let large_body = DefaultBodyLimit::max(LARGE_BODY_LIMIT);
	Router::new()
		.route("/", get(landing::landing))
		.route("/agent-card.json", get(landing::agent_card))
		.route("/health", get(landing::health))
		.route(
			"/v1/create",
			post(c::create::create_campaign).layer(large_body),
		)
		.route("/v1/list", get(c::list::list_campaigns))
		.route(
			"/v1/{id}",
			get(c::get::get_campaign)
				.merge(patch(c::update::update_campaign).layer(large_body))
				.delete(c::delete::delete_campaign),
		)
		.route("/v1/{id}/send", post(c::send::send_campaign))
		.route("/v1/{id}/resume", post(c::resume::resume_campaign))
		.route("/v1/{id}/schedule", post(c::schedule::schedule_campaign))
		.route(
			"/v1/{id}/unschedule",
			post(c::unschedule::unschedule_campaign),
		)
		.route("/v1/{id}/cancel", post(c::cancel::cancel_campaign))
		.route("/v1/{id}/duplicate", post(c::duplicate::duplicate_campaign))
		.route("/v1/{id}/test", post(c::test_send::test_campaign))
		.route("/v1/{id}/recipients", get(c::recipients::list_recipients))
		.merge(reloop_service::openapi::routes(PREFIX, openapi()))
}
