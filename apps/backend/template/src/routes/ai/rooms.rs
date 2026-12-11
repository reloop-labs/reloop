//! The TS service's hidden collaboration admin routes (`routes/room/*`):
//! `GET /rooms`, `GET /rooms/{roomName}`, `POST /rooms/{roomName}/save`,
//! `GET /rooms/{roomName}/export`, `GET /docs`, `DELETE /docs/{roomName}`.
//! They are hidden from the API reference, and their errors are TS's
//! `{"error": "..."}` bodies, not the standard error shape.
//!
//! Live rooms and stored documents belong to `collab`; these handlers reach
//! them only through [`RoomStore`], which `collab::Hub` implements. Every
//! route requires `Auth`, and a room is only ever looked at after its
//! template was found in the caller's organization.
//!
//! Mounted by `super::router` as `rooms::router::<crate::collab::Hub>()`
//! (`collab/store.rs`).

use std::{collections::HashSet, sync::Arc, time::SystemTime};

use axum::{
	Json, Router,
	extract::{FromRef, Path, State},
	http::StatusCode,
	response::{IntoResponse, Response},
	routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, SecondsFormat, Utc};
use reloop_service::{
	ApiError,
	auth::{Auth, AuthContext},
	cache::Redis,
};
use serde_json::{Value, json};

use crate::{
	audit::{self, AuditEntry, Outcome, RequestInfo},
	db,
	state::AppState,
};

/// A live room, as this process sees it.
#[derive(Debug, Clone)]
pub struct LiveRoom {
	pub name: String,
	pub clients: usize,
	pub last_activity: SystemTime,
}

/// What these routes need from collaboration. Implemented by `collab::Hub`.
pub trait RoomStore: Send + Sync + 'static {
	/// This process's live rooms of `organization_id`.
	fn live_rooms(&self, organization_id: &str) -> Vec<LiveRoom>;
	fn live_room(&self, name: &str) -> Option<LiveRoom>;
	/// A live room's full state (`Y.encodeStateAsUpdate`, v1) and its socket
	/// count.
	fn export_live(&self, name: &str) -> Option<(Vec<u8>, usize)>;
	/// The stored document (snapshot plus pending updates) as one v1 update;
	/// `None` when there is no stored snapshot (TS `getDoc`).
	fn export_stored(
		&self,
		redis: &Redis,
		name: &str,
	) -> impl Future<Output = anyhow::Result<Option<Vec<u8>>>> + Send;
	/// Writes a live room's full state now (TS `writeState`); `false` when
	/// the room is not live.
	fn save(&self, redis: &Redis, name: &str) -> impl Future<Output = anyhow::Result<bool>> + Send;
	/// Which of `names` have a stored document (`yjsdoc:<name>`).
	fn existing_docs(
		&self,
		redis: &Redis,
		names: &[String],
	) -> impl Future<Output = anyhow::Result<Vec<String>>> + Send;
	/// Deletes the stored document; a live room's sockets are closed first
	/// so it cannot write the document back.
	fn delete_doc(
		&self,
		redis: &Redis,
		name: &str,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
}

/// The routes, relative to `/api/template`, for the store `H`
/// (`router::<crate::collab::Hub>()`).
pub fn router<H: RoomStore>() -> Router<AppState>
where
	Arc<H>: FromRef<AppState>,
{
	Router::new()
		.route("/rooms", get(list_rooms::<H>))
		.route("/rooms/{roomName}", get(get_room::<H>))
		.route("/rooms/{roomName}/save", post(save_room::<H>))
		.route("/rooms/{roomName}/export", get(export_room::<H>))
		.route("/docs", get(list_docs::<H>))
		.route("/docs/{roomName}", delete(delete_doc::<H>))
}

/// Ids longer than this are never template ids (`varchar(255)`).
const MAX_ROOM_NAME: usize = 255;

fn error(status: StatusCode, message: impl Into<String>) -> Response {
	(status, Json(json!({ "error": message.into() }))).into_response()
}

fn not_found(room: &str) -> Response {
	error(StatusCode::NOT_FOUND, format!("Room \"{room}\" not found"))
}

fn unavailable() -> Response {
	error(StatusCode::SERVICE_UNAVAILABLE, "Persistence unavailable")
}

fn iso(time: SystemTime) -> String {
	DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn room_json(room: &LiveRoom) -> Value {
	json!({
		"name": room.name,
		"clients": room.clients,
		"lastActivity": iso(room.last_activity),
	})
}

fn organization_id(ctx: &AuthContext) -> &str {
	ctx.organization_id.as_deref().unwrap_or_default()
}

/// `findByIdAndOrg`: `Ok(false)` for another organization's, a deleted or
/// an impossible id; `Err` is the 500 to send.
async fn template_exists(
	state: &AppState,
	id: &str,
	organization_id: &str,
) -> Result<bool, Response> {
	if id.is_empty() || id.len() > MAX_ROOM_NAME {
		return Ok(false);
	}
	db::find_template(&state.db, id, organization_id)
		.await
		.map(|row| row.is_some())
		.map_err(|e| ApiError::internal(e).into_response())
}

async fn list_rooms<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
) -> Response {
	let organization_id = organization_id(&ctx);
	let rooms = hub.live_rooms(organization_id);
	// Rooms of deleted templates are left out, as TS did by intersecting
	// with the organization's templates; only the live rooms are looked up.
	let names: Vec<String> = rooms.iter().map(|r| r.name.clone()).collect();
	let live: HashSet<String> = if names.is_empty() {
		HashSet::new()
	} else {
		match sqlx::query_scalar(
			"SELECT id FROM template WHERE id = ANY($1) AND organization_id = $2 AND deleted_at IS NULL",
		)
		.bind(&names)
		.bind(organization_id)
		.fetch_all(&state.db)
		.await
		{
			Ok(ids) => ids.into_iter().collect(),
			Err(e) => return ApiError::internal(e).into_response(),
		}
	};
	let rooms: Vec<Value> = rooms
		.iter()
		.filter(|room| live.contains(&room.name))
		.map(room_json)
		.collect();
	Json(json!({ "rooms": rooms })).into_response()
}

async fn get_room<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
	Path(room_name): Path<String>,
) -> Response {
	match template_exists(&state, &room_name, organization_id(&ctx)).await {
		Ok(true) => {}
		Ok(false) => return not_found(&room_name),
		Err(response) => return response,
	}
	match hub.live_room(&room_name) {
		Some(room) => Json(room_json(&room)).into_response(),
		None => not_found(&room_name),
	}
}

async fn export_room<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
	Path(room_name): Path<String>,
) -> Response {
	match template_exists(&state, &room_name, organization_id(&ctx)).await {
		Ok(true) => {}
		Ok(false) => return not_found(&room_name),
		Err(response) => return response,
	}
	if let Some((update, clients)) = hub.export_live(&room_name) {
		return Json(json!({
			"roomName": room_name,
			"state": STANDARD.encode(update),
			"clients": clients,
			"source": "live",
		}))
		.into_response();
	}
	match hub.export_stored(&state.redis, &room_name).await {
		Ok(Some(update)) => Json(json!({
			"roomName": room_name,
			"state": STANDARD.encode(update),
			"clients": 0,
			"source": "persisted",
		}))
		.into_response(),
		Ok(None) => not_found(&room_name),
		Err(e) => {
			tracing::error!(error = %format!("{e:#}"), "Exporting a stored room failed");
			unavailable()
		}
	}
}

async fn list_docs<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
) -> Response {
	let ids: Vec<String> = match sqlx::query_scalar(
		"SELECT id FROM template WHERE organization_id = $1 AND deleted_at IS NULL",
	)
	.bind(organization_id(&ctx))
	.fetch_all(&state.db)
	.await
	{
		Ok(ids) => ids,
		Err(e) => return ApiError::internal(e).into_response(),
	};
	match hub.existing_docs(&state.redis, &ids).await {
		Ok(docs) => Json(json!({ "docs": docs })).into_response(),
		Err(e) => {
			// TS answered an empty list when persistence was unavailable.
			tracing::warn!(error = %format!("{e:#}"), "Listing stored documents failed");
			Json(json!({ "docs": [] })).into_response()
		}
	}
}

/// Publishes the audit entry for a room change, as TS `auditLogHook`.
fn audited(
	state: &AppState,
	ctx: &AuthContext,
	request: &RequestInfo,
	action: &str,
	response: Response,
) -> Response {
	let status = response.status();
	let failure;
	let outcome = if status.is_success() {
		Outcome::Success(json!({ "success": true }))
	} else {
		failure = ApiError::new(
			status.as_u16(),
			status.canonical_reason().unwrap_or("Error"),
		);
		Outcome::Failure(&failure.body)
	};
	audit::publish(
		&state.bus,
		&AuditEntry {
			resource: &audit::TEMPLATE,
			action,
			success_status: StatusCode::OK.as_u16(),
			status: status.as_u16(),
			outcome,
			ctx,
			request,
			request_body: None,
			environment: state.config.environment(),
		},
	);
	response
}

async fn save_room<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(room_name): Path<String>,
) -> Response {
	let response = async {
		match template_exists(&state, &room_name, organization_id(&ctx)).await {
			Ok(true) => {}
			Ok(false) => return not_found(&room_name),
			Err(response) => return response,
		}
		match hub.save(&state.redis, &room_name).await {
			Ok(true) => Json(json!({ "success": true, "roomName": room_name })).into_response(),
			Ok(false) => not_found(&room_name),
			Err(e) => {
				tracing::error!(error = %format!("{e:#}"), "Saving a room failed");
				unavailable()
			}
		}
	}
	.await;
	audited(&state, &ctx, &request, "saved", response)
}

async fn delete_doc<H: RoomStore>(
	State(state): State<AppState>,
	State(hub): State<Arc<H>>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(room_name): Path<String>,
) -> Response {
	let response = async {
		match template_exists(&state, &room_name, organization_id(&ctx)).await {
			Ok(true) => {}
			Ok(false) => return not_found(&room_name),
			Err(response) => return response,
		}
		match hub.delete_doc(&state.redis, &room_name).await {
			Ok(()) => Json(json!({ "success": true, "roomName": room_name })).into_response(),
			Err(e) => {
				tracing::error!(error = %format!("{e:#}"), "Deleting a stored document failed");
				unavailable()
			}
		}
	}
	.await;
	audited(&state, &ctx, &request, "document_deleted", response)
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, UNIX_EPOCH};

	use super::*;

	#[test]
	fn bodies_match_the_ts_routes() {
		let room = LiveRoom {
			name: "tmpl_1".into(),
			clients: 2,
			last_activity: UNIX_EPOCH + Duration::from_millis(1_700_000_000_123),
		};
		assert_eq!(
			room_json(&room),
			json!({"name": "tmpl_1", "clients": 2, "lastActivity": "2023-11-14T22:13:20.123Z"})
		);
		assert_eq!(not_found("x").status(), StatusCode::NOT_FOUND);
		assert_eq!(unavailable().status(), StatusCode::SERVICE_UNAVAILABLE);
	}
}
