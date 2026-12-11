//! End-to-end tests of the template and version routes against the local
//! Postgres and Redis (`bun docker:up`). Each test gets its own organizations,
//! user and API keys and deletes them afterwards, even on panic. Without the
//! local stack the tests print a note and pass.

use std::{future::Future, sync::Arc};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{auth::apikey, middleware::rate_limit::RateLimit};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{app::PREFIX, config::Config, state::AppState};

struct Fixture {
	state: AppState,
	org: String,
	other_org: String,
	user: String,
	key: String,
	other_key: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Ok(state) = crate::build_state(Arc::new(Config::from_env())) else {
		return;
	};
	if reloop_service::db::ping(&state.db).await.is_err() || state.redis.ping().await.is_err() {
		eprintln!("skipping: local Postgres / Redis not reachable");
		return;
	}
	let s = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		org: format!("org_tpl_test_{s}"),
		other_org: format!("org_tpl_test_o_{s}"),
		user: format!("user_tpl_test_{s}"),
		key: format!("rl_test_{s}_tpl"),
		other_key: format!("rl_test_{s}_tplo"),
		state,
	});
	let task = fixture.clone();
	let outcome = tokio::spawn(async move {
		task.insert_rows().await;
		test(task).await;
	})
	.await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn exec(&self, sql: &str, binds: &[&str]) {
		let mut query = sqlx::query(sql);
		for bind in binds {
			query = query.bind(*bind);
		}
		query.execute(&self.state.db).await.unwrap();
	}

	async fn insert_rows(&self) {
		for org in [&self.org, &self.other_org] {
			self.exec(
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Template test', $1, now())",
				&[org],
			)
			.await;
		}
		self.exec(
			"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
			&[&self.user],
		)
		.await;
		for (secret, org, suffix) in [
			(&self.key, &self.org, "a"),
			(&self.other_key, &self.other_org, "b"),
		] {
			self.exec(
				"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
				 rate_limit_enabled, rate_limit_time_window, rate_limit_max, request_count, remaining, \
				 created_at, updated_at) \
				 VALUES ($1, 'test', 'rl_test', 'rl_', $2, $3, $4, true, false, 1000, 100, 0, 100, now(), now())",
				&[
					&format!("api_key_{suffix}_{}", self.user),
					&apikey::hash_api_key(secret),
					org,
					&self.user,
				],
			)
			.await;
		}
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			for statement in [
				"DELETE FROM template_version WHERE template_id IN (SELECT id FROM template WHERE organization_id = $1)",
				"DELETE FROM template WHERE organization_id = $1",
				"DELETE FROM apikey WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
			] {
				let _ = sqlx::query(statement)
					.bind(org)
					.execute(&self.state.db)
					.await;
			}
		}
		let cache = self
			.state
			.redis
			.cache(reloop_service::auth::keys::SESSION_CACHE_REDIS_PREFIX, 5);
		for secret in [&self.key, &self.other_key] {
			let _ = apikey::invalidate(&cache, &apikey::hash_api_key(secret)).await;
		}
		let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
			.bind(&self.user)
			.execute(&self.state.db)
			.await;
	}

	fn app(&self) -> Router {
		reloop_service::server::build(
			PREFIX,
			crate::routes(&self.state),
			RateLimit::from_env(self.state.redis.clone()),
			self.state.clone(),
		)
	}

	async fn call(
		&self,
		key: &str,
		method: &str,
		path: &str,
		body: Option<Value>,
	) -> (StatusCode, Value) {
		let mut request = Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("user-agent", "template-test")
			.header("x-api-key", key);
		let body = match body {
			Some(body) => {
				request = request.header(header::CONTENT_TYPE, "application/json");
				Body::from(body.to_string())
			}
			None => Body::empty(),
		};
		let response = self
			.app()
			.oneshot(request.body(body).unwrap())
			.await
			.unwrap();
		let status = response.status();
		let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024)
			.await
			.unwrap();
		(
			status,
			serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		)
	}

	async fn create(&self, body: Value) -> Value {
		let (status, created) = self.call(&self.key, "POST", "/v1/create", Some(body)).await;
		assert_eq!(status, StatusCode::OK, "{created}");
		created
	}
}

#[tokio::test]
async fn crud_round_trip() {
	with_fixture(|f| async move {
		let content = json!([{ "type": "paragraph", "content": [{ "type": "text", "text": "Hi {{{first_name}}}" }] }]);
		let created = f.create(json!({ "name": "  Untitled  ", "content": content })).await;
		let id = created["id"].as_str().unwrap().to_string();
		assert!(id.starts_with("tmpl_"));
		assert_eq!(created["name"], "Untitled");
		assert_eq!(created["slug"], "untitled");
		assert_eq!(created["status"], "draft");
		assert_eq!(created["currentVersion"], 1);
		assert_eq!(created["deletedAt"], Value::Null);
		assert_eq!(
			created["variables"],
			json!([{ "name": "first_name", "type": "string", "defaultValue": null }])
		);
		let keys: Vec<&str> = created.as_object().unwrap().keys().map(String::as_str).collect();
		assert_eq!(
			keys,
			[
				"id", "name", "slug", "description", "subject", "fromEmail", "replyTo", "previewText",
				"organizationId", "createdByUserId", "status", "content", "variables",
				"currentVersion", "thumbnailUrl", "isDefault", "deletedAt", "createdAt", "updatedAt"
			]
		);

		// A second "Untitled" gets the next free slug.
		let second = f.create(json!({ "name": "Untitled" })).await;
		assert_eq!(second["slug"], "untitled-2");

		let (status, got) = f.call(&f.key, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got, created);
		let (status, by_slug) = f.call(&f.key, "GET", "/v1/slug/untitled", None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(by_slug["id"], id.as_str());

		// Renaming before the first publish moves the generated slug along.
		let (status, renamed) = f
			.call(&f.key, "PUT", &format!("/v1/{id}"), Some(json!({ "name": "Welcome Email" })))
			.await;
		assert_eq!(status, StatusCode::OK, "{renamed}");
		assert_eq!(renamed["slug"], "welcome-email");

		// An explicit slug that is taken is a 409; a bad one a 422.
		let (status, error) = f
			.call(&f.key, "PUT", &format!("/v1/{id}"), Some(json!({ "slug": "untitled-2" })))
			.await;
		assert_eq!(status, StatusCode::CONFLICT, "{error}");
		assert_eq!(error["message"], "Template slug already in use");
		let (status, _) = f
			.call(&f.key, "PUT", &format!("/v1/{id}"), Some(json!({ "slug": "Bad Slug" })))
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({ "name": "x", "slug": "welcome-email" })))
			.await;
		assert_eq!(status, StatusCode::CONFLICT, "{error}");
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({ "name": "   " })))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

		// Explicit variables are normalized and deduped.
		let (_, updated) = f
			.call(
				&f.key,
				"PUT",
				&format!("/v1/{id}"),
				Some(json!({ "variables": [
					{ "name": "{{a}}", "type": "number", "defaultValue": "1" },
					{ "name": "a", "type": "string", "defaultValue": null },
				] })),
			)
			.await;
		assert_eq!(updated["variables"], json!([{ "name": "a", "type": "number", "defaultValue": "1" }]));

		let (status, copy) = f.call(&f.key, "POST", &format!("/v1/{id}/duplicate"), None).await;
		assert_eq!(status, StatusCode::OK, "{copy}");
		assert_eq!(copy["name"], "Welcome Email (Copy)");
		assert_eq!(copy["slug"], "welcome-email-copy");
		assert_eq!(copy["status"], "draft");

		// Pages: two of three, then the rest by cursor.
		let (status, page) = f.call(&f.key, "GET", "/v1/list?limit=2", None).await;
		assert_eq!(status, StatusCode::OK, "{page}");
		assert_eq!(page["total"], 2);
		assert_eq!(page["hasMore"], true);
		let cursor = page["nextCursor"].as_str().unwrap();
		let (_, rest) = f.call(&f.key, "GET", &format!("/v1/list?limit=2&cursor={cursor}"), None).await;
		assert_eq!(rest["total"], 1);
		assert_eq!(rest["hasMore"], false);
		assert_eq!(rest["nextCursor"], Value::Null);
		let (status, _) = f.call(&f.key, "GET", "/v1/list?page=abc", None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		let (status, deleted) = f.call(&f.key, "DELETE", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(deleted, json!({ "success": true, "id": id }));
		let (status, error) = f.call(&f.key, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		assert_eq!(error["message"], "Template not found");
		// A deleted template releases its slug.
		let again = f.create(json!({ "name": "x", "slug": "welcome-email" })).await;
		assert_eq!(again["slug"], "welcome-email");
	})
	.await;
}

#[tokio::test]
async fn other_organizations_see_nothing() {
	with_fixture(|f| async move {
		let created = f.create(json!({ "name": "Private" })).await;
		let id = created["id"].as_str().unwrap();
		for (method, path, body) in [
			("GET", format!("/v1/{id}"), None),
			(
				"PUT",
				format!("/v1/{id}"),
				Some(json!({ "name": "Stolen" })),
			),
			("DELETE", format!("/v1/{id}"), None),
			("POST", format!("/v1/{id}/duplicate"), None),
			("GET", format!("/v1/{id}/versions"), None),
			(
				"POST",
				format!("/v1/{id}/versions"),
				Some(json!({ "content": [] })),
			),
			(
				"POST",
				format!("/v1/{id}/test"),
				Some(json!({ "to": "a@b.test", "html": "<p>x</p>" })),
			),
			("GET", "/v1/slug/private".to_string(), None),
		] {
			let (status, body) = f.call(&f.other_key, method, &path, body).await;
			assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
		}
		let (_, list) = f.call(&f.other_key, "GET", "/v1/list", None).await;
		assert_eq!(list["total"], 0);
		let (_, got) = f.call(&f.key, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(got["name"], "Private");
		// Unauthenticated: 401.
		let (status, _) = f.call("rl_nope", "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
	})
	.await;
}

#[tokio::test]
async fn versions_are_numbered_once_each_under_concurrency() {
	with_fixture(|f| async move {
		let created = f.create(json!({ "name": "Versioned", "subject": "Hello" })).await;
		let id = created["id"].as_str().unwrap().to_string();

		let saves = (0..8).map(|i| {
			let f = f.clone();
			let id = id.clone();
			async move {
				let body = json!({ "content": [{ "type": "text", "text": format!("v{i} {{{{{{name}}}}}}") }], "isMajor": i % 4 == 3 });
				f.call(&f.key, "POST", &format!("/v1/{id}/versions"), Some(body)).await
			}
		});
		let results = futures_util::future::join_all(saves).await;
		let mut numbers: Vec<i64> = results
			.iter()
			.map(|(status, body)| {
				assert_eq!(*status, StatusCode::OK, "{body}");
				body["version"].as_i64().unwrap()
			})
			.collect();
		numbers.sort_unstable();
		assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
		let drafts: Vec<i64> = results.iter().filter_map(|(_, b)| b["draftNumber"].as_i64()).collect();
		let published: Vec<i64> = results.iter().filter_map(|(_, b)| b["publishNumber"].as_i64()).collect();
		assert_eq!(drafts.len(), 6);
		assert_eq!(published.len(), 2);
		let first = &results[0].1;
		assert_eq!(first["subject"], "Hello");
		assert_eq!(first["variables"], json!([{ "name": "name", "type": "string", "defaultValue": null }]));

		let (status, versions) = f.call(&f.key, "GET", &format!("/v1/{id}/versions"), None).await;
		assert_eq!(status, StatusCode::OK);
		let versions = versions.as_array().unwrap();
		assert_eq!(versions.len(), 8);
		assert_eq!(versions[0]["version"], 8);
		assert_eq!(versions[0]["createdBy"]["id"], f.user.as_str());

		let (_, template) = f.call(&f.key, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(template["status"], "published");
		let active = template["currentVersion"].as_i64().unwrap();
		let active_id = versions.iter().find(|v| v["version"] == active).unwrap()["id"].as_str().unwrap();
		let other = versions.iter().find(|v| v["version"] != active).unwrap();
		let other_id = other["id"].as_str().unwrap();

		let (status, error) = f
			.call(&f.key, "DELETE", &format!("/v1/{id}/versions/{active_id}"), None)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
		assert_eq!(error["why"], "Cannot delete the active template version.");

		let (status, restored) = f
			.call(&f.key, "POST", &format!("/v1/{id}/versions/{other_id}/restore"), None)
			.await;
		assert_eq!(status, StatusCode::OK, "{restored}");
		assert_eq!(restored["currentVersion"], other["version"]);
		assert_eq!(restored["content"], other["content"]);

		let (status, deleted) = f
			.call(&f.key, "DELETE", &format!("/v1/{id}/versions/{active_id}"), None)
			.await;
		assert_eq!(status, StatusCode::OK, "{deleted}");
		assert_eq!(deleted["id"], active_id);
		let (status, _) = f
			.call(&f.key, "DELETE", &format!("/v1/{id}/versions/{active_id}"), None)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn thumbnails_are_requested_where_ts_requested_them() {
	use crate::thumbnail_calls::spy::{self, Kind};

	with_fixture(|f| async move {
		let created = f.create(json!({ "name": "Thumbs" })).await;
		let id = created["id"].as_str().unwrap().to_string();
		let kinds = || {
			spy::calls_for(&id)
				.into_iter()
				.map(|c| c.kind)
				.collect::<Vec<_>>()
		};
		let put = |body: Value| {
			let f = f.clone();
			let id = id.clone();
			async move {
				let (status, out) = f
					.call(&f.key, "PUT", &format!("/v1/{id}"), Some(body))
					.await;
				assert_eq!(status, StatusCode::OK, "{out}");
			}
		};
		let save = |body: Value| {
			let f = f.clone();
			let id = id.clone();
			async move {
				let (status, out) = f
					.call(&f.key, "POST", &format!("/v1/{id}/versions"), Some(body))
					.await;
				assert_eq!(status, StatusCode::OK, "{out}");
				out
			}
		};

		// Updates without HTML, or with blank HTML, ask for nothing.
		put(json!({ "name": "Renamed" })).await;
		put(json!({ "renderedHtml": "  \n " })).await;
		assert!(kinds().is_empty());

		// A draft autosave with HTML, nothing published: a draft thumbnail.
		put(json!({ "content": [], "renderedHtml": "<p>draft</p>" })).await;
		let calls = spy::calls_for(&id);
		assert_eq!(kinds(), [Kind::Draft]);
		assert_eq!(calls[0].html, "<p>draft</p>");
		assert_eq!(calls[0].organization_id, f.org);

		// A version without HTML asks for nothing; with HTML, a refresh
		// (drafts and publishes alike).
		save(json!({ "content": [] })).await;
		assert_eq!(kinds(), [Kind::Draft]);
		save(json!({ "content": [], "renderedHtml": "<p>v</p>" })).await;
		let published =
			save(json!({ "content": [], "isMajor": true, "renderedHtml": "<p>pub</p>" })).await;
		assert_eq!(kinds(), [Kind::Draft, Kind::Refresh, Kind::Refresh]);
		assert_eq!(spy::calls_for(&id)[2].html, "<p>pub</p>");

		// Once published, draft autosaves no longer drive the thumbnail.
		put(json!({ "renderedHtml": "<p>later</p>" })).await;
		// Restore and duplicate never rendered in TS either.
		let version_id = published["id"].as_str().unwrap();
		let (status, _) = f
			.call(
				&f.key,
				"POST",
				&format!("/v1/{id}/versions/{version_id}/restore"),
				None,
			)
			.await;
		assert_eq!(status, StatusCode::OK);
		let (status, copy) = f
			.call(&f.key, "POST", &format!("/v1/{id}/duplicate"), None)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(kinds(), [Kind::Draft, Kind::Refresh, Kind::Refresh]);
		assert!(spy::calls_for(copy["id"].as_str().unwrap()).is_empty());

		// Failed requests ask for nothing.
		let (status, _) = f
			.call(
				&f.other_key,
				"PUT",
				&format!("/v1/{id}"),
				Some(json!({ "renderedHtml": "<p>x</p>" })),
			)
			.await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		assert_eq!(kinds().len(), 3);
	})
	.await;
}
