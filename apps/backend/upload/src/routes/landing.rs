//! `/` (banner), `/agent-card.json` (agent discovery) and `/health`.

use std::time::Instant;

use axum::{
	extract::State,
	http::header,
	response::{IntoResponse, Json},
};
use chrono::{SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::app::AppState;

pub async fn landing() -> &'static str {
	include_str!("../../assets/landing.txt")
}

pub async fn agent_card() -> impl IntoResponse {
	(
		[(header::CONTENT_TYPE, "application/json")],
		include_str!("../../assets/agent-card.json"),
	)
}

fn now_iso() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub async fn health(State(state): State<AppState>) -> Json<Value> {
	let started = Instant::now();
	let checks = async {
		state.redis.ping().await?;
		reloop_service::db::ping(&state.db).await?;
		state.storage.head_bucket().await
	};
	Json(match checks.await {
		Ok(()) => json!({
			"status": "CONNECTED",
			"success": true,
			"responseTime": format!("{}ms", started.elapsed().as_millis()),
			"timestamp": now_iso(),
		}),
		Err(error) => json!({
			"status": "DISCONNECTED",
			"success": false,
			"error": format!("{error:#}"),
			"timestamp": now_iso(),
		}),
	})
}
