//! Tests against the local Postgres (`PG_URL`, default the `bun setup`
//! stack). Each test gets its own organizations and user, deleted afterwards
//! even on panic (contacts, groups, channels and properties cascade). When
//! Postgres is unreachable the tests print a note and pass.

use std::{future::Future, sync::Arc};

use serde_json::json;

use super::{
	channel_membership, create, delete, get, group_membership, list, properties, update,
	validate::{self, ContactRef},
};
use crate::{config::Config, routes::suppression, state::AppState};

struct Fixture {
	state: AppState,
	org: String,
	other_org: String,
	user: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Ok(mut state) = crate::build_state(Arc::new(Config::from_env())) else {
		eprintln!("skipping: state could not be built");
		return;
	};
	let url = std::env::var("PG_URL")
		.unwrap_or_else(|_| "postgresql://reloop:reloop123@localhost:5432/reloop".into());
	let Ok(db) = reloop_service::db::connect_lazy(&url) else {
		return;
	};
	if reloop_service::db::ping(&db).await.is_err() {
		eprintln!("skipping: local Postgres not reachable");
		return;
	}
	state.db = db;
	let suffix = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		state,
		org: format!("org_rs_contacts_{suffix}"),
		other_org: format!("org_rs_contacts_other_{suffix}"),
		user: format!("user_rs_contacts_{suffix}"),
	});
	let db = &fixture.state.db;
	for org in [&fixture.org, &fixture.other_org] {
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust test', $1, now())",
		)
		.bind(org)
		.execute(db)
		.await
		.unwrap();
	}
	sqlx::query(
		"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
	)
	.bind(&fixture.user)
	.execute(db)
	.await
	.unwrap();

	let outcome = tokio::spawn(test(fixture.clone())).await;
	for org in [&fixture.org, &fixture.other_org] {
		let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
			.bind(org)
			.execute(db)
			.await;
	}
	let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
		.bind(&fixture.user)
		.execute(db)
		.await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	async fn create(
		&self,
		org: &str,
		body: serde_json::Value,
	) -> reloop_service::ApiResult<create::Created> {
		let input = validate::create_body(Some(&body))?;
		create::create(&self.state, org, &self.user, input).await
	}

	async fn channel(&self, default_subscription: &str) -> String {
		let id = format!("chn_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO channel (id, name, organization_id, user_id, default_subscription)
			 VALUES ($1, $1, $2, $3, $4::default_subscription)",
		)
		.bind(&id)
		.bind(&self.org)
		.bind(&self.user)
		.bind(default_subscription)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	async fn group(&self, org: &str) -> String {
		let id = format!("grp_{}", cuid2::create_id());
		sqlx::query(
			r#"INSERT INTO "group" (id, name, organization_id, user_id) VALUES ($1, $1, $2, $3)"#,
		)
		.bind(&id)
		.bind(org)
		.bind(&self.user)
		.execute(&self.state.db)
		.await
		.unwrap();
		id
	}

	async fn row(&self, id: &str) -> Option<(String, Option<String>, bool)> {
		sqlx::query_as(
			"SELECT status::text, first_name, deleted_at IS NOT NULL FROM contact WHERE id = $1",
		)
		.bind(id)
		.fetch_optional(&self.state.db)
		.await
		.unwrap()
	}

	async fn delete(&self, id: &str) -> bool {
		let mut tx = self.state.db.begin().await.unwrap();
		let deleted = delete::delete_or_tombstone(&mut tx, id, &self.org)
			.await
			.unwrap();
		tx.commit().await.unwrap();
		deleted.is_some()
	}
}

#[tokio::test]
async fn create_normalizes_enrolls_and_types_properties() {
	with_fixture(|f| async move {
		let opt_in = f.channel("opt_in").await;
		let opt_out = f.channel("opt_out").await;
		let group = f.group(&f.org).await;
		let foreign_group = f.group(&f.other_org).await;
		let created = f
			.create(
				&f.org,
				json!({
					"email": "Bob@Example.COM",
					"firstName": "",
					"properties": {"plan": "<b>pro</b>", "seats": 3},
					"groupIds": [group, foreign_group],
					"channels": [{"channelId": opt_out, "subscription": "opt_in"}],
				}),
			)
			.await
			.unwrap();
		let body = serde_json::to_value(&created.response).unwrap();
		assert_eq!(body["email"], "bob@example.com");
		assert_eq!(body["firstName"], serde_json::Value::Null);
		assert_eq!(body["properties"], json!({"plan": "pro", "seats": 3}));
		assert_eq!(body["groups"], json!([]));
		assert_eq!(body["event"], "contact.create");
		assert!(body.get("suppressionSource").is_none());
		let mut channels: Vec<(String, String)> = body["channels"]
			.as_array()
			.unwrap()
			.iter()
			.map(|c| {
				(
					c["id"].as_str().unwrap().into(),
					c["subscription"].as_str().unwrap().into(),
				)
			})
			.collect();
		channels.sort();
		let mut expected = vec![
			(opt_in, "opt_in".to_string()),
			(opt_out, "opt_in".to_string()),
		];
		expected.sort();
		assert_eq!(channels, expected);

		// Only the organization's own group was joined.
		let groups: Vec<String> =
			sqlx::query_scalar("SELECT group_id FROM contact_group WHERE contact_id = $1")
				.bind(&created.response.id)
				.fetch_all(&f.state.db)
				.await
				.unwrap();
		assert_eq!(groups, [group]);

		// Same address in another case: a conflict, not a second contact.
		let error = f
			.create(&f.org, json!({"email": "BOB@example.com"}))
			.await
			.err()
			.unwrap();
		assert_eq!(error.status.as_u16(), 409);
		// Another organization may hold the same address.
		assert!(
			f.create(&f.other_org, json!({"email": "bob@example.com"}))
				.await
				.is_ok()
		);

		// Retrieve by id or by (any-case) email, never across organizations.
		let got = get::get(&f.state, &f.org, "BOB%40example.com")
			.await
			.unwrap();
		assert_eq!(got.id, created.response.id);
		assert_eq!(
			get::get(&f.state, &f.other_org, &created.response.id)
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			404
		);
	})
	.await;
}

#[tokio::test]
async fn delete_keeps_opt_outs_and_recreate_never_relaxes_them() {
	with_fixture(|f| async move {
		// A plain subscribed contact is removed outright.
		let plain = f
			.create(&f.org, json!({"email": "plain@example.com"}))
			.await
			.unwrap();
		assert!(f.delete(&plain.response.id).await);
		assert!(f.row(&plain.response.id).await.is_none());
		assert!(!f.delete(&plain.response.id).await);

		// An unsubscribed one keeps a tombstone with no personal fields.
		let channel = f.channel("opt_in").await;
		let gone = f
			.create(
				&f.org,
				json!({"email": "gone@example.com", "firstName": "Ann", "status": "unsubscribed",
					"properties": {"x": "y"},
					"channels": [{"channelId": channel, "subscription": "opt_out"}]}),
			)
			.await
			.unwrap();
		assert!(f.delete(&gone.response.id).await);
		assert_eq!(
			f.row(&gone.response.id).await,
			Some(("unsubscribed".into(), None, true))
		);
		let values: i64 =
			sqlx::query_scalar("SELECT count(*) FROM contact_property_value WHERE contact_id = $1")
				.bind(&gone.response.id)
				.fetch_one(&f.state.db)
				.await
				.unwrap();
		assert_eq!(values, 0);

		// Re-creating asks for "subscribed" and gets the opt-out back,
		// including the channel opt-out despite the opt_in default.
		let again = f
			.create(
				&f.org,
				json!({"email": "Gone@example.com", "status": "subscribed"}),
			)
			.await
			.unwrap();
		assert_eq!(again.response.id, gone.response.id);
		assert_eq!(again.response.status, "unsubscribed");
		assert_eq!(again.response.channels.len(), 1);
		assert_eq!(again.response.channels[0].subscription, "opt_out");
	})
	.await;
}

#[tokio::test]
async fn update_replaces_properties_and_records_resubscribes() {
	with_fixture(|f| async move {
		let created = f
			.create(
				&f.org,
				json!({"email": "u@example.com", "status": "blocked",
				"properties": {"plan": "free", "seats": 1}}),
			)
			.await
			.unwrap();
		let id = created.response.id.clone();
		let input = validate::update_body(Some(&json!({
			"status": "subscribed", "properties": {"plan": "pro"}
		})))
		.unwrap();
		let updated = update::update(&f.state, &f.org, &id, input).await.unwrap();
		assert_eq!(updated.previous_status, "blocked");
		assert_eq!(
			serde_json::to_value(&updated.response.properties).unwrap(),
			json!({"plan": "pro"})
		);
		assert!(updated.changes.iter().any(|c| c.field == "properties.plan"));
		let unsuppressed: Option<chrono::NaiveDateTime> =
			sqlx::query_scalar("SELECT unsuppressed_at FROM contact WHERE id = $1")
				.bind(&id)
				.fetch_one(&f.state.db)
				.await
				.unwrap();
		assert!(unsuppressed.is_some());

		// A type mismatch is a 400 and rolls back the whole update.
		let input =
			validate::update_body(Some(&json!({"firstName": "X", "properties": {"plan": 5}})))
				.unwrap();
		let error = update::update(&f.state, &f.org, &id, input)
			.await
			.err()
			.unwrap();
		assert_eq!(error.body.message, "Property type mismatch");
		assert_eq!(f.row(&id).await.unwrap().1, None);

		// Taking another contact's address is a conflict.
		f.create(&f.org, json!({"email": "taken@example.com"}))
			.await
			.unwrap();
		let input = validate::update_body(Some(&json!({"email": "TAKEN@example.com"}))).unwrap();
		assert_eq!(
			update::update(&f.state, &f.org, &id, input)
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			409
		);

		// Other organizations cannot touch it.
		let input = validate::update_body(Some(&json!({"firstName": "Y"}))).unwrap();
		assert_eq!(
			update::update(&f.state, &f.other_org, &id, input)
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			404
		);
	})
	.await;
}

#[tokio::test]
async fn upsert_restores_values_and_definitions() {
	with_fixture(|f| async move {
		let created = f
			.create(
				&f.org,
				json!({"email": "p@example.com", "properties": {"a": "1"}}),
			)
			.await
			.unwrap();
		let id = created.response.id;
		let mut tx = f.state.db.begin().await.unwrap();
		let empty = serde_json::Map::new();
		properties::upsert(&mut tx, &id, &f.org, &f.user, &empty)
			.await
			.unwrap();
		assert!(
			properties::typed_properties(&mut tx, &id, &f.org)
				.await
				.unwrap()
				.is_empty()
		);
		let again = json!({"a": "2"});
		properties::upsert(&mut tx, &id, &f.org, &f.user, again.as_object().unwrap())
			.await
			.unwrap();
		assert_eq!(
			serde_json::Value::Object(
				properties::typed_properties(&mut tx, &id, &f.org)
					.await
					.unwrap()
			),
			json!({"a": "2"})
		);
		tx.commit().await.unwrap();
	})
	.await;
}

#[tokio::test]
async fn suppressions_block_once_and_revive_tombstones() {
	with_fixture(|f| async move {
		let (contact, created, note) =
			suppression::suppress(&f.state, &f.org, &f.user, "New@Example.com", "  asked  ")
				.await
				.unwrap();
		assert!(created);
		assert_eq!(contact.email, "new@example.com");
		assert_eq!(contact.status, "blocked");
		assert_eq!(note, "asked");
		let error = suppression::suppress(&f.state, &f.org, &f.user, "new@example.com", "again")
			.await
			.err()
			.unwrap();
		assert_eq!(error.status.as_u16(), 409);

		let existing = f
			.create(&f.org, json!({"email": "old@example.com"}))
			.await
			.unwrap();
		let (contact, created, _) =
			suppression::suppress(&f.state, &f.org, &f.user, "OLD@example.com", "r")
				.await
				.unwrap();
		assert!(!created);
		assert_eq!(contact.id, existing.response.id);
	})
	.await;
}

#[tokio::test]
async fn lists_are_org_scoped_escaped_and_paginated() {
	with_fixture(|f| async move {
		for i in 0..3 {
			f.create(&f.org, json!({"email": format!("a{i}@example.com")}))
				.await
				.unwrap();
		}
		f.create(
			&f.org,
			json!({"email": "x%y@example.com", "status": "blocked"}),
		)
		.await
		.unwrap();
		f.create(&f.other_org, json!({"email": "a9@example.com"}))
			.await
			.unwrap();

		let query = |pairs: &[(&str, &str)]| {
			validate::contact_query(&super::shared::QueryParams::new(
				pairs
					.iter()
					.map(|(k, v)| (k.to_string(), v.to_string()))
					.collect(),
			))
			.unwrap()
		};
		let page = list::list(&f.state, &f.org, &query(&[("limit", "2")]))
			.await
			.unwrap();
		assert_eq!(page.total_contacts, 4);
		assert_eq!(page.contacts.len(), 2);
		assert!(page.has_more);
		let cursor = page.next_cursor.clone().unwrap();
		let next = list::list(
			&f.state,
			&f.org,
			&query(&[("limit", "2"), ("cursor", &cursor)]),
		)
		.await
		.unwrap();
		assert_eq!(next.contacts.len(), 2);
		assert!(!next.has_more);
		let seen: Vec<&str> = page
			.contacts
			.iter()
			.chain(&next.contacts)
			.map(|c| c.email.as_str())
			.collect();
		assert!(!seen.contains(&"a9@example.com"));

		// `%` is literal, not a wildcard.
		let found = list::list(&f.state, &f.org, &query(&[("search", "x%")]))
			.await
			.unwrap();
		assert_eq!(found.total, 1);
		let found = list::list(&f.state, &f.org, &query(&[("search", "%")]))
			.await
			.unwrap();
		assert_eq!(found.total, 1);
		let suppressed = list::list(&f.state, &f.org, &query(&[("suppressed", "true")]))
			.await
			.unwrap();
		assert_eq!(suppressed.total, 1);
		assert_eq!(
			suppressed.contacts[0].suppression_source,
			Some(Some("manual"))
		);
		let error = list::list(
			&f.state,
			&f.org,
			&query(&[("suppressed", "true"), ("cursor", &cursor)]),
		)
		.await
		.err()
		.unwrap();
		assert_eq!(error.status.as_u16(), 400);
	})
	.await;
}

#[tokio::test]
async fn memberships_are_idempotent_and_org_scoped() {
	with_fixture(|f| async move {
		let contact = f
			.create(&f.org, json!({"email": "m@example.com"}))
			.await
			.unwrap();
		let group = f.group(&f.org).await;
		let foreign = f.group(&f.other_org).await;
		let by_email = ContactRef {
			contact_id: None,
			email: Some("M@example.com".into()),
		};
		let added = group_membership::add(&f.state.db, &f.org, &group, &by_email)
			.await
			.unwrap();
		assert_eq!(added.changes.len(), 1);
		let again = group_membership::add(&f.state.db, &f.org, &group, &by_email)
			.await
			.unwrap();
		assert!(again.changes.is_empty());
		assert_eq!(
			group_membership::add(&f.state.db, &f.org, &foreign, &by_email)
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			404
		);
		let removed = group_membership::remove(&f.state.db, &f.org, &group, &by_email)
			.await
			.unwrap();
		assert_eq!(removed.changes.len(), 1);
		let readded = group_membership::add(&f.state.db, &f.org, &group, &by_email)
			.await
			.unwrap();
		assert_eq!(readded.changes.len(), 1);

		let channel = f.channel("opt_out").await;
		let by_id = ContactRef {
			contact_id: Some(contact.response.id.clone()),
			email: None,
		};
		channel_membership::add(&f.state.db, &f.org, &channel, &by_id, "opt_in")
			.await
			.unwrap();
		assert_eq!(
			channel_membership::add(&f.state.db, &f.org, &channel, &by_id, "opt_in")
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			409
		);
		let updated = channel_membership::update(&f.state.db, &f.org, &channel, &by_id, "opt_out")
			.await
			.unwrap();
		assert_eq!(updated.body.status, "unenrolled");
		assert_eq!(updated.changes.len(), 2);
		let same = channel_membership::update(&f.state.db, &f.org, &channel, &by_id, "opt_out")
			.await
			.unwrap();
		assert!(same.changes.is_empty());
		assert_eq!(
			channel_membership::update(&f.state.db, &f.other_org, &channel, &by_id, "opt_in")
				.await
				.err()
				.unwrap()
				.status
				.as_u16(),
			404
		);
	})
	.await;
}

/// `POST /import` with an unrestricted key: one bad row does not stop the
/// others, and an address that exists is only ever made more restrictive.
#[tokio::test]
async fn import_creates_updates_and_skips() {
	use axum::{body::Body, http::Request};
	use tower::ServiceExt;

	with_fixture(|f| async move {
		let group = f.group(&f.org).await;
		let mut ids = Vec::new();
		for (email, status) in [
			("known@example.com", "subscribed"),
			("leaves@example.com", "subscribed"),
			("left@example.com", "unsubscribed"),
			("blocked@example.com", "blocked"),
		] {
			let created = f
				.create(&f.org, json!({"email": email, "status": status}))
				.await
				.unwrap();
			ids.push(created.response.id);
		}
		let key = insert_api_key(&f, "dom_unused", false).await;
		let app = crate::routes::router().with_state(f.state.clone());
		let import = |body: serde_json::Value| {
			let request = Request::post("/v1/import")
				.header("x-api-key", key.clone())
				.header("content-type", "application/json")
				.body(Body::from(body.to_string()))
				.unwrap();
			let app = app.clone();
			async move {
				let response = app.oneshot(request).await.unwrap();
				let status = response.status().as_u16();
				let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
					.await
					.unwrap();
				let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
				(status, body)
			}
		};

		let (status, body) = import(json!({"contacts": [
			{"email": "New@Example.com", "firstName": "Ada", "groupIds": [group], "properties": {"plan": "pro"}},
			{"email": "known@example.com", "status": "subscribed"},
			{"email": "not-an-email"},
			{"email": "Leaves@example.com", "status": "unsubscribed"},
			{"email": "left@example.com", "status": "subscribed"},
			{"email": "blocked@example.com", "status": "unsubscribed"},
			{"email": "new@example.com"},
			{"email": "new2@example.com", "status": "unsubscribed"},
		]}))
		.await;
		assert_eq!(status, 200, "{body}");
		assert_eq!(body["created"], 2, "{body}");
		assert_eq!(body["updated"], 1, "{body}");
		assert_eq!(body["skipped"], 4, "{body}");
		assert_eq!(body["failed"], 1, "{body}");
		assert_eq!(body["errors"][0]["index"], 2, "{body}");
		assert_eq!(
			body["errors"][0]["message"],
			"/email must be an email address"
		);

		let statuses: Vec<String> = {
			let mut out = Vec::new();
			for id in &ids {
				out.push(f.row(id).await.unwrap().0);
			}
			out
		};
		assert_eq!(
			statuses,
			["subscribed", "unsubscribed", "unsubscribed", "blocked"]
		);
		let members: i64 = sqlx::query_scalar(
			"SELECT count(*) FROM contact_group cg JOIN contact c ON c.id = cg.contact_id
			 WHERE cg.group_id = $1 AND c.email = 'new@example.com'",
		)
		.bind(&group)
		.fetch_one(&f.state.db)
		.await
		.unwrap();
		assert_eq!(members, 1);

		let too_many: Vec<_> = (0..=validate::MAX_CONTACTS_PER_IMPORT)
			.map(|i| json!({"email": format!("m{i}@example.com")}))
			.collect();
		for bad in [
			json!({}),
			json!({"contacts": []}),
			json!({"contacts": "x"}),
			json!({"contacts": too_many}),
		] {
			let (status, body) = import(bad).await;
			assert_eq!(status, 422);
			assert_eq!(body["errors"][0]["path"], "/contacts");
		}
	})
	.await;
}

/// Every CRUD path answers 401 (it exists and checks auth first) at the
/// mounts the TS service used, and the documented operations carry the TS
/// operation ids.
#[tokio::test]
async fn routes_exist_at_both_mounts_and_require_auth() {
	use axum::{body::Body, http::Request};
	use tower::ServiceExt;

	let Ok(state) = crate::build_state(Arc::new(Config::from_env())) else {
		return;
	};
	let app = crate::routes::router().with_state(state);
	let mut cases = Vec::new();
	for prefix in ["", "/v1"] {
		for (method, path) in [
			("POST", "/create"),
			("POST", "/import"),
			("GET", "/retrieve/con_1"),
			("GET", "/list"),
			("GET", "/stats/subscription-activity"),
			("PATCH", "/con_1"),
			("DELETE", "/con_1"),
			("POST", "/suppressions"),
			("POST", "/channel/chn_1"),
			("PATCH", "/channel/chn_1"),
			("POST", "/group/grp_1"),
			("DELETE", "/group/grp_1"),
		] {
			cases.push((method, format!("{prefix}{path}")));
		}
	}
	for (method, path) in [
		("POST", "/v1/properties/create"),
		("GET", "/v1/properties/list"),
		("PATCH", "/v1/properties/cp_1"),
		("DELETE", "/v1/properties/cp_1"),
		("POST", "/v1/groups/create"),
		("GET", "/v1/groups/list"),
		("GET", "/v1/groups/grp_1"),
		("PATCH", "/v1/groups/grp_1"),
		("DELETE", "/v1/groups/grp_1"),
		("GET", "/v1/groups/grp_1/contacts"),
		("POST", "/v1/channels/create"),
		("GET", "/v1/channels/list"),
		("GET", "/v1/channels/chn_1"),
		("PATCH", "/v1/channels/chn_1"),
		("DELETE", "/v1/channels/chn_1"),
	] {
		cases.push((method, path.to_string()));
	}
	for (method, path) in cases {
		let request = Request::builder()
			.method(method)
			.uri(&path)
			.header("content-type", "application/json")
			.body(Body::from("{}"))
			.unwrap();
		let response = app.clone().oneshot(request).await.unwrap();
		assert_eq!(response.status().as_u16(), 401, "{method} {path}");
	}

	let spec = serde_json::to_value(crate::app::openapi()).unwrap();
	let ids: Vec<String> = spec["paths"]
		.as_object()
		.unwrap()
		.values()
		.flat_map(|item| item.as_object().unwrap().values())
		.filter_map(|op| {
			op.get("operationId")
				.and_then(|v| v.as_str())
				.map(str::to_string)
		})
		.collect();
	for id in [
		"postApiContactsV1Create",
		"getApiContactsV1RetrieveByContact_id",
		"patchApiContactsV1ByContact_id",
		"deleteApiContactsV1GroupByGroup_id",
		"deleteApiContactsV1PropertiesByContact_property_id",
		"getApiContactsV1GroupsByGroup_idContacts",
		"patchApiContactsV1ChannelsByChannel_id",
	] {
		assert!(ids.iter().any(|found| found == id), "{id} missing");
	}
	assert!(spec["paths"].get("/api/contacts/create").is_none());
}

/// Inserts an enabled API key for the fixture's organization; with
/// `restricted`, scoped to one domain (an `api_key_scope` row). Returns the
/// plaintext key.
async fn insert_api_key(f: &Fixture, domain_id: &str, restricted: bool) -> String {
	use reloop_service::auth::apikey::{generate_api_key, hash_api_key};

	let key = generate_api_key();
	let id = format!("api_key_ctrs{}", cuid2::create_id());
	sqlx::query(
		"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
		 rate_limit_enabled, rate_limit_time_window, rate_limit_max, request_count, remaining, \
		 created_at, updated_at) VALUES ($1, 'test', 'rl_test', 'rl_test', $2, $3, $4, true, \
		 true, 1000, 100, 0, 100, now(), now())",
	)
	.bind(&id)
	.bind(hash_api_key(&key))
	.bind(&f.org)
	.bind(&f.user)
	.execute(&f.state.db)
	.await
	.unwrap();
	if restricted {
		sqlx::query(
			"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email) \
			 VALUES ($1, $2, $3, $4, NULL)",
		)
		.bind(format!("aks_{}", cuid2::create_id()))
		.bind(&id)
		.bind(&f.org)
		.bind(domain_id)
		.execute(&f.state.db)
		.await
		.unwrap();
	}
	key
}

/// A domain-restricted key gets 403 `API key not allowed to access
/// contacts` on every route that reads or changes the audience, and still
/// reads property, group and channel definitions; an unrestricted key of the
/// same organization is never refused.
#[tokio::test]
async fn restricted_api_keys_cannot_touch_the_audience() {
	use axum::{body::Body, http::Request};
	use reloop_service::auth::{apikey, keys::SESSION_CACHE_REDIS_PREFIX};
	use tower::ServiceExt;

	with_fixture(|f| async move {
		let domain_id = format!("dom_ctrs_{}", cuid2::create_id());
		sqlx::query("INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $1 || '.example.test', $2, $3)")
			.bind(&domain_id)
			.bind(&f.org)
			.bind(&f.user)
			.execute(&f.state.db)
			.await
			.unwrap();
		let full = insert_api_key(&f, &domain_id, false).await;
		let restricted = insert_api_key(&f, &domain_id, true).await;
		let contact = f.create(&f.org, json!({"email": "r@example.com"})).await.unwrap();
		let group = f.group(&f.org).await;
		let channel = f.channel("opt_out").await;
		let c = contact.response.id.clone();

		let app = crate::routes::router().with_state(f.state.clone());
		let call = |method: &'static str, path: String, key: String, body: serde_json::Value| {
			let app = app.clone();
			async move {
				let request = Request::builder()
					.method(method)
					.uri(path)
					.header("x-api-key", key)
					.header("content-type", "application/json")
					.body(Body::from(body.to_string()))
					.unwrap();
				let response = app.oneshot(request).await.unwrap();
				let status = response.status().as_u16();
				let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
				(status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_default())
			}
		};

		let by_id = json!({"contact_id": c});
		let refused: Vec<(&str, String, serde_json::Value)> = vec![
			("POST", "/create".into(), json!({"email": "new@example.com"})),
			("POST", "/v1/import".into(), json!({"contacts": [{"email": "new@example.com"}]})),
			("GET", format!("/retrieve/{c}"), json!({})),
			("GET", "/v1/list".into(), json!({})),
			("GET", "/stats/subscription-activity".into(), json!({})),
			("PATCH", format!("/v1/{c}"), json!({"firstName": "X"})),
			("POST", "/v1/suppressions".into(), json!({"email": "s@example.com", "reason": "r"})),
			("POST", format!("/channel/{channel}"), by_id.clone()),
			("PATCH", format!("/v1/channel/{channel}"), json!({"contact_id": c, "subscription": "opt_in"})),
			("POST", format!("/group/{group}"), by_id.clone()),
			("DELETE", format!("/v1/group/{group}"), by_id.clone()),
			("POST", "/v1/properties/create".into(), json!({"name": "plan", "type": "string"})),
			("PATCH", "/v1/properties/cp_x".into(), json!({"fallbackValue": null})),
			("DELETE", "/v1/properties/cp_x".into(), json!({})),
			("POST", "/v1/groups/create".into(), json!({"name": "g"})),
			("PATCH", format!("/v1/groups/{group}"), json!({"name": "g2"})),
			("GET", format!("/v1/groups/{group}/contacts"), json!({})),
			("DELETE", format!("/v1/groups/{group}"), json!({})),
			("POST", "/v1/channels/create".into(), json!({"name": "c"})),
			("PATCH", format!("/v1/channels/{channel}"), json!({"name": "c2"})),
			("DELETE", format!("/v1/channels/{channel}"), json!({})),
			("GET", format!("/v1/preferences/generate?contactId={c}"), json!({})),
			("DELETE", format!("/{c}"), json!({})),
		];
		for (method, path, body) in &refused {
			let (status, error) = call(method, path.clone(), restricted.clone(), body.clone()).await;
			assert_eq!(status, 403, "{method} {path}: {error}");
			assert_eq!(error["message"], "API key not allowed to access contacts", "{method} {path}");
			assert_eq!(error["code"], "forbidden");
			assert_eq!(error["link"], "https://reloop.sh/docs/learn/api-keys");
		}
		// Nothing changed behind the refusals.
		assert!(f.row(&c).await.is_some_and(|(_, first_name, deleted)| first_name.is_none() && !deleted));

		for path in [
			"/v1/properties/list".to_string(),
			"/v1/groups/list".into(),
			format!("/v1/groups/{group}"),
			"/v1/channels/list".into(),
			format!("/v1/channels/{channel}"),
		] {
			let (status, body) = call("GET", path.clone(), restricted.clone(), json!({})).await;
			assert_eq!(status, 200, "GET {path}: {body}");
		}

		// The unrestricted key is let through everywhere (whatever the
		// route then answers), ending with the delete.
		for (method, path, body) in refused {
			let (status, error) = call(method, path.clone(), full.clone(), body).await;
			assert!(status != 403 && status != 401, "{method} {path}: {status} {error}");
		}
		assert!(f.row(&c).await.is_none());

		let cache = f.state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 5);
		for key in [&full, &restricted] {
			let _ = apikey::invalidate(&cache, &apikey::hash_api_key(key)).await;
		}
		let _ = sqlx::query("DELETE FROM apikey WHERE organization_id = $1")
			.bind(&f.org)
			.execute(&f.state.db)
			.await;
	})
	.await;
}
