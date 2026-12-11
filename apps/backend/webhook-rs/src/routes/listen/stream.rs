//! `GET /v1/listen/stream`: the SSE stream a `reloop webhooks listen`
//! session reads from.

use std::sync::Arc;

use axum::{
	extract::{Query, State, rejection::QueryRejection},
	http::{HeaderMap, header},
	response::Response,
};
use reloop_service::{
	ApiResult,
	auth::{Auth, AuthContext, Authenticator},
	sse,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
	listen::{
		ListenSession, event_subject, new_session_id, now_iso,
		relay::{Reauth, listen_events},
		relay_unavailable,
		store::ListenStore,
		truncate_utf16,
	},
	routes::test_events::{
		body::{invalid_in, utf16_len},
		organization_of,
	},
	state::AppState,
};

/// `listenStreamQuery.forwardTo` `maxLength`.
pub const FORWARD_TO_MAX_LENGTH: usize = 2048;
/// The `User-Agent` is stored as the session's `client` up to this length.
pub const CLIENT_MAX_LENGTH: usize = 256;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenStreamQuery {
	forward_to: Option<String>,
}

/// `forwardTo`, trimmed; empty means none.
pub fn forward_to(query: ListenStreamQuery) -> ApiResult<Option<String>> {
	let Some(raw) = query.forward_to else {
		return Ok(None);
	};
	if utf16_len(&raw) > FORWARD_TO_MAX_LENGTH {
		return Err(invalid_in(
			"query",
			"/forwardTo",
			format!("must be at most {FORWARD_TO_MAX_LENGTH} characters"),
		));
	}
	let trimmed = raw.trim();
	Ok((!trimmed.is_empty()).then(|| trimmed.to_string()))
}

/// Whether credentials still name the caller that opened the stream.
pub fn same_caller(original: &AuthContext, now: Option<&AuthContext>) -> bool {
	now.is_some_and(|now| {
		now.user_id == original.user_id
			&& now.organization_id == original.organization_id
			&& now.api_key_id == original.api_key_id
			&& now.auth_type == original.auth_type
	})
}

/// Re-runs `auth` with the request's own headers. They stay in memory for
/// the life of the stream and are never logged.
fn reauth(auth: Arc<Authenticator>, headers: HeaderMap, original: AuthContext) -> Reauth {
	let headers = Arc::new(headers);
	let original = Arc::new(original);
	Arc::new(move || {
		let auth = auth.clone();
		let headers = headers.clone();
		let original = original.clone();
		Box::pin(async move { same_caller(&original, auth.auth(&headers).await.as_ref()) })
	})
}

pub async fn listen_stream(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	headers: HeaderMap,
	query: Result<Query<ListenStreamQuery>, QueryRejection>,
) -> ApiResult<Response> {
	let organization_id = organization_of(&ctx)?.to_string();
	let query = query
		.map(|Query(query)| query)
		.map_err(|_| invalid_in("query", "/", "invalid query string"))?;
	let forward_to = forward_to(query)?;
	let client = headers
		.get(header::USER_AGENT)
		.and_then(|value| value.to_str().ok())
		.map(|ua| truncate_utf16(ua, CLIENT_MAX_LENGTH).to_string());

	// Refused (429) before anything is opened.
	let slot = state
		.listen_streams
		.acquire(&organization_id, &ctx.user_id)?;

	let session = ListenSession {
		session_id: new_session_id(),
		organization_id: organization_id.clone(),
		user_id: ctx.user_id.clone(),
		forward_to,
		client,
		connected_at: now_iso(),
		api_key_id: Some(ctx.api_key_id.clone()),
	};
	// Subscribe before announcing presence, so a sender that sees the
	// session online cannot publish before anyone listens.
	let subscription = state
		.bus
		.subscribe_subject(event_subject(&session.session_id))
		.await
		.map_err(relay_unavailable)?;
	let store = ListenStore::new(state.redis.clone());
	// Best effort, as in TS: the heartbeat retries it every 15 s.
	if let Err(error) = store.save(&session).await {
		tracing::warn!(error = %format!("{error:#}"), "Could not save listen presence");
	}
	tracing::info!(
		session_id = %session.session_id,
		organization_id = %organization_id,
		"Webhook listener connected"
	);

	let events = listen_events(
		session,
		Box::pin(subscription.into_json_stream::<Value>()),
		Arc::new(store),
		reauth(state.auth.clone(), headers, ctx),
	);
	Ok(sse::response(slot, events))
}

#[cfg(test)]
mod tests {
	use reloop_service::auth::AuthType;

	use super::*;

	fn query(forward_to: Option<&str>) -> ListenStreamQuery {
		ListenStreamQuery {
			forward_to: forward_to.map(String::from),
		}
	}

	#[test]
	fn forward_to_is_trimmed_and_capped() {
		assert_eq!(forward_to(query(None)).unwrap(), None);
		assert_eq!(forward_to(query(Some("   "))).unwrap(), None);
		assert_eq!(
			forward_to(query(Some("  http://localhost:3000/hook "))).unwrap(),
			Some("http://localhost:3000/hook".into())
		);
		let long = "x".repeat(FORWARD_TO_MAX_LENGTH + 1);
		let err = forward_to(query(Some(&long))).unwrap_err();
		assert_eq!(err.status, 422);
		assert_eq!(err.body.errors.unwrap()[0].path, "/forwardTo");
	}

	#[test]
	fn reauth_requires_the_same_caller() {
		let original = AuthContext {
			user_id: "u1".into(),
			organization_id: Some("org_1".into()),
			platform_role: None,
			auth_type: AuthType::Apikey,
			api_key_id: Some("key_1".into()),
		};
		assert!(same_caller(&original, Some(&original.clone())));
		assert!(!same_caller(&original, None));
		for changed in [
			AuthContext {
				user_id: "u2".into(),
				..original.clone()
			},
			AuthContext {
				organization_id: Some("org_2".into()),
				..original.clone()
			},
			AuthContext {
				api_key_id: Some("key_2".into()),
				..original.clone()
			},
			AuthContext {
				auth_type: AuthType::Session,
				api_key_id: None,
				..original.clone()
			},
		] {
			assert!(!same_caller(&original, Some(&changed)));
		}
	}
}
