//! `GET /generate` (hidden): a signed preference link for a contact.

use axum::{
	Json,
	extract::{Query, State, rejection::QueryRejection},
	response::{IntoResponse, Response},
};
use reloop_service::{
	auth::Auth,
	middleware::route_limit::RouteLimit,
	unsubscribe::{TOKEN_EXPIRY, preferences_page_url, sign_preferences_token_expiring},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{database, db};
use crate::{
	routes::export::{fail, route_limit, stream::query_error, with_headers},
	state::AppState,
};

const LIMIT: RouteLimit = RouteLimit {
	namespace: "generate-pref-token",
	max: 30,
	window_seconds: 60,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateQuery {
	pub contact_id: Option<String>,
	pub email: Option<String>,
}

/// The same shape whether or not the contact exists (no enumeration).
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GenerateResponse {
	pub token: Option<String>,
	pub url: Option<String>,
	pub expires_at: Option<String>,
	pub contact_id: Option<String>,
	pub email: Option<String>,
}

/// The URL the TS builds: `${BASE_URL}/preferences/${token}`, with the
/// base as configured (one trailing slash dropped).
fn page_url(base_url: &str, token: &str) -> String {
	preferences_page_url(token, base_url)
}

pub async fn generate_token(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	query: Result<Query<GenerateQuery>, QueryRejection>,
) -> Response {
	let Query(query) = match query {
		Ok(query) => query,
		Err(rejection) => return query_error(rejection).into_response(),
	};
	// A token unlocks the contact's preferences (read, unsubscribe,
	// re-enroll) and the lookup reveals whether an address is in the
	// audience, so domain-scoped keys may not mint them.
	match reloop_service::scope::for_caller(&state.db, &ctx).await {
		Ok(scope) if scope.is_restricted() => {
			return crate::errors::restricted_key(
				crate::routes::contact::shared::RESTRICTED_ACTION,
			)
			.into_response();
		}
		Ok(_) => {}
		Err(error) => return crate::routes::contact::errors::database(error).into_response(),
	}
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let limit_headers = match route_limit(&state.redis, &LIMIT, Some(&organization_id)).await {
		Ok(headers) => headers,
		Err(response) => return response,
	};

	let contact_id = query.contact_id.filter(|v| !v.is_empty());
	let email = query.email.filter(|v| !v.is_empty());
	let lookup = match (&contact_id, &email) {
		(None, None) => {
			let body = json!({ "message": "Either 'contactId' or 'email' must be provided." });
			return with_headers(Json(body).into_response(), &limit_headers);
		}
		(Some(id), _) => db::contact_by_id(&state.db, &organization_id, id).await,
		(None, Some(email)) => {
			db::contact_by_email(&state.db, &organization_id, &email.to_lowercase()).await
		}
	};
	let contact = match lookup {
		Ok(contact) => contact,
		Err(error) => return fail(database(error), &limit_headers),
	};
	let Some(contact) = contact else {
		return with_headers(
			Json(GenerateResponse::default()).into_response(),
			&limit_headers,
		);
	};

	// One expiry for both the token and the response (the TS computed two).
	let expires_at_ms = chrono::Utc::now().timestamp_millis() + TOKEN_EXPIRY.as_millis() as i64;
	let token = sign_preferences_token_expiring(
		&contact.id,
		&organization_id,
		expires_at_ms,
		&state.config.preferences_secret,
	);
	let response = GenerateResponse {
		url: Some(page_url(&state.config.base_url, &token)),
		token: Some(token),
		expires_at: chrono::DateTime::from_timestamp_millis(expires_at_ms)
			.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
		contact_id: Some(contact.id),
		email: Some(contact.email),
	};
	with_headers(Json(response).into_response(), &limit_headers)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn not_found_shape_is_all_nulls() {
		assert_eq!(
			serde_json::to_string(&GenerateResponse::default()).unwrap(),
			r#"{"token":null,"url":null,"expiresAt":null,"contactId":null,"email":null}"#
		);
		assert_eq!(
			page_url("https://x.test", "a.b"),
			"https://x.test/preferences/a.b"
		);
	}
}
