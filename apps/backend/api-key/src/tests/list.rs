//! `GET /v1`: cursor and page pagination, sorting and search.

use axum::http::StatusCode;
use serde_json::Value;

use super::support::{Reply, call, with_fixture};

fn names(reply: &Reply) -> Vec<&str> {
	reply.body["apiKeys"]
		.as_array()
		.unwrap()
		.iter()
		.map(|key| key["name"].as_str().unwrap())
		.collect()
}

#[tokio::test]
async fn list_paginates_by_cursor_and_by_page() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		for name in ["alpha", "bravo", "charlie"] {
			fx.create_key(name).await;
		}

		let reply = call(&app, "GET", "/v1?limit=2", auth, None).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let first = reply.body;
		assert_eq!(first["total"], 4);
		assert_eq!(first["page"], 1);
		assert_eq!(first["limit"], 2);
		assert_eq!(first["hasMore"], true);
		assert_eq!(first["object"], "api_key");
		assert_eq!(first["event"], "api-key.list");
		assert_eq!(first["apiKeys"][0]["event"], "api-key.list");
		let cursor = first["nextCursor"].as_str().unwrap().to_string();

		let reply = call(
			&app,
			"GET",
			&format!("/v1?limit=2&cursor={cursor}"),
			auth,
			None,
		)
		.await;
		let second = reply.body;
		assert_eq!(second["hasMore"], false);
		assert_eq!(second["nextCursor"], Value::Null);
		let mut seen: Vec<&Value> = first["apiKeys"]
			.as_array()
			.unwrap()
			.iter()
			.chain(second["apiKeys"].as_array().unwrap())
			.map(|key| &key["id"])
			.collect();
		seen.sort_by_key(|id| id.to_string());
		seen.dedup();
		assert_eq!(seen.len(), 4);

		// Any other sort pages by number and never returns a cursor.
		let reply = call(&app, "GET", "/v1?sort=name:asc&page=2&limit=2", auth, None).await;
		assert_eq!(names(&reply), ["caller", "charlie"]);
		assert_eq!(reply.body["nextCursor"], Value::Null);

		let reply = call(
			&app,
			"GET",
			&format!("/v1?sort=name:asc&cursor={cursor}"),
			auth,
			None,
		)
		.await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(
			reply.body["message"],
			"cursor cannot be combined with this sort"
		);
		let reply = call(&app, "GET", "/v1?cursor=garbage", auth, None).await;
		assert_eq!(reply.status, StatusCode::BAD_REQUEST);
		assert_eq!(reply.body["message"], "Invalid cursor");
	})
	.await;
}

#[tokio::test]
async fn search_matches_wildcard_characters_literally() {
	with_fixture(|fx| async move {
		let app = fx.app();
		let caller = fx.create_key("caller").await;
		let auth = Some(caller.plaintext_key.as_str());
		for name in ["bravo", "100% off", "key_one", "keyXone", r"back\slash"] {
			fx.create_key(name).await;
		}
		for (q, expected) in [
			("rav", vec!["bravo"]),
			// `%`, `_` and `\` would otherwise match any text or character.
			("%25", vec!["100% off"]),
			("key_one", vec!["key_one"]),
			("%5C", vec![r"back\slash"]),
		] {
			let reply = call(&app, "GET", &format!("/v1?q={q}"), auth, None).await;
			assert_eq!(reply.status, StatusCode::OK, "{q}");
			assert_eq!(names(&reply), expected, "q={q}");
			assert_eq!(reply.body["total"], expected.len(), "q={q}");
		}
	})
	.await;
}
