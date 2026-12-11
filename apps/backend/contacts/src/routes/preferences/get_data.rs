//! `GET /data?token=` (public): what the preference page shows.

use axum::{
	Json,
	extract::{Query, State, rejection::QueryRejection},
	response::{IntoResponse, Response},
};
use reloop_service::{ApiError, middleware::route_limit::RouteLimit};
use serde::{Deserialize, Serialize};

use super::{database, db, verify};
use crate::{
	routes::export::{download::ClientIp, fail, route_limit, stream::query_error, with_headers},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "get-preference-data",
	max: 60,
	window_seconds: 60,
};

/// The token is a query parameter, not a path segment, so it stays out of
/// access logs, history and `Referer`.
#[derive(Debug, Deserialize)]
pub struct DataQuery {
	pub token: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactView {
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: String,
}

#[derive(Debug, Serialize)]
pub struct OrganizationView {
	pub name: String,
}

#[derive(Debug, Serialize)]
pub struct PreferencesData {
	pub contact: ContactView,
	pub organization: OrganizationView,
	pub channels: Vec<db::ChannelPreference>,
}

/// `ContactErrors.contactNotFound`.
pub(crate) fn contact_not_found() -> ApiError {
	ApiError::new(404, "Contact not found")
		.why("The requested contact was not found or you don't have permission to access it.")
		.fix("Verify the contact ID and ensure it belongs to your active organization.")
}

pub async fn get_preferences_data(
	State(state): State<AppState>,
	ClientIp(ip): ClientIp,
	query: Result<Query<DataQuery>, QueryRejection>,
) -> Response {
	let Query(query) = match query {
		Ok(query) => query,
		Err(rejection) => return query_error(rejection).into_response(),
	};
	let limit_headers = match route_limit(&state.redis, &LIMIT, ip.as_deref()).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};
	match data(&state, &query.token).await {
		Ok(body) => with_headers(Json(body).into_response(), &limit_headers),
		Err(error) => fail(error, &limit_headers),
	}
}

async fn data(state: &AppState, token: &str) -> Result<PreferencesData, ApiError> {
	let token = verify(state, token)?;
	let (org, contact) = (&token.organization_id, &token.contact_id);
	let contact_row = db::contact_by_id(&state.db, org, contact)
		.await
		.map_err(database)?
		.ok_or_else(contact_not_found)?;
	let (name, channels) = tokio::try_join!(
		db::organization_name(&state.db, org),
		db::public_channels(&state.db, org, contact)
	)
	.map_err(database)?;
	Ok(PreferencesData {
		contact: ContactView {
			email: contact_row.email,
			first_name: contact_row.first_name,
			last_name: contact_row.last_name,
			status: contact_row.status,
		},
		organization: OrganizationView {
			name: name.unwrap_or_else(|| "Reloop".to_string()),
		},
		channels,
	})
}
