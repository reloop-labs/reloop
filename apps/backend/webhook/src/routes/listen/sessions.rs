//! `GET /v1/listen/sessions`: the organization's online listeners, newest
//! first, for the dashboard tester.

use axum::{Json, extract::State};
use reloop_service::{ApiError, ApiResult, auth::Auth};
use serde::Serialize;

use crate::{
	listen::{ListenSession, store::ListenStore},
	routes::test_events::organization_of,
	state::AppState,
};

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenSessionResponse {
	pub session_id: String,
	pub forward_to: Option<String>,
	pub client: Option<String>,
	pub connected_at: String,
}

impl From<ListenSession> for ListenSessionResponse {
	fn from(session: ListenSession) -> Self {
		Self {
			session_id: session.session_id,
			forward_to: session.forward_to,
			client: session.client,
			connected_at: session.connected_at,
		}
	}
}

#[derive(Debug, Serialize)]
pub struct ListenSessionListResponse {
	pub sessions: Vec<ListenSessionResponse>,
}

pub async fn list_sessions(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<ListenSessionListResponse>> {
	let organization_id = organization_of(&ctx)?;
	let sessions = ListenStore::new(state.redis.clone())
		.list(organization_id)
		.await
		.map_err(|e| ApiError::internal(format!("{e:#}")))?;
	Ok(Json(ListenSessionListResponse {
		sessions: sessions.into_iter().map(Into::into).collect(),
	}))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn exposes_only_the_ts_fields() {
		let session = ListenSession {
			session_id: "wls_1".into(),
			organization_id: "org_1".into(),
			user_id: "user_1".into(),
			forward_to: Some("http://localhost:3000".into()),
			client: Some("reloop-cli".into()),
			connected_at: "2026-01-01T00:00:00.000Z".into(),
			api_key_id: Some(Some("key_1".into())),
		};
		let json = serde_json::to_string(&ListenSessionListResponse {
			sessions: vec![session.into()],
		})
		.unwrap();
		assert_eq!(
			json,
			r#"{"sessions":[{"sessionId":"wls_1","forwardTo":"http://localhost:3000","client":"reloop-cli","connectedAt":"2026-01-01T00:00:00.000Z"}]}"#
		);
	}
}
