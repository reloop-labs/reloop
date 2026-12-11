//! `GET /v1/events`: the organization's custom events with their properties,
//! most recently updated first.

use std::collections::HashMap;

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	response::Response,
};
use reloop_service::ApiResult;

use crate::{
	access::FullAccess,
	audit::RequestInfo,
	db,
	models::{EventListResponse, EventResponse, PropertyRow},
	routes::{Call, internal, query},
	state::AppState,
	validate::{self, ListParams},
};

/// List events
///
/// Lists org-defined events and their property schemas
#[utoipa::path(
	get,
	path = "/v1/events/",
	tag = "Events",
	operation_id = "getApiWorkflowV1Events",
	params(crate::models::ListQueryDoc),
	responses(
		(status = 200, body = EventListResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_events(
	State(state): State<AppState>,
	access: FullAccess,
	request: RequestInfo,
	params: Result<Query<ListParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &access, request);
	let result = async {
		let page = validate::list_query(&query(params)?)?;
		list(&state, access.organization_id(), page).await
	}
	.await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	organization_id: &str,
	page: validate::Page,
) -> ApiResult<EventListResponse> {
	let (rows, total) = tokio::try_join!(
		db::list_events(&state.db, organization_id, page.limit, page.offset()),
		db::count_events(&state.db, organization_id),
	)
	.map_err(internal)?;
	let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
	let properties = db::properties_for(&state.db, organization_id, &ids)
		.await
		.map_err(internal)?;
	let mut by_event: HashMap<&str, Vec<PropertyRow>> = HashMap::new();
	for property in &properties {
		by_event
			.entry(property.event_id.as_str())
			.or_default()
			.push(property.clone());
	}
	Ok(EventListResponse {
		events: rows
			.iter()
			.map(|row| {
				EventResponse::new(
					row,
					by_event.get(row.id.as_str()).map_or(&[], Vec::as_slice),
				)
			})
			.collect(),
		total,
		page: page.page,
		limit: page.limit,
	})
}
