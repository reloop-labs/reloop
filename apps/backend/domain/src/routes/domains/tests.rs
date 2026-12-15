//! The domain CRUD controllers against the local stack: create, get, list,
//! update, delete, and create again (undelete). Skips when Postgres is down.

use reloop_send::domain_age_cap::seed_registrar_creation_date;
use serde_json::Value;

use super::{
	create::create_domain_controller,
	delete::delete_domain_controller,
	get::get_domain_controller,
	list::{DOMAIN_LIST_EVENT, list_domains_controller},
	models::{CreateDomainBody, DomainQuery, UpdateDomainBody},
	raw,
	update::update_domain_controller,
};
use crate::{extract::parse_json, test_support::with_db};

fn keys(value: &Value) -> Vec<&str> {
	value
		.as_object()
		.map(|map| map.keys().map(String::as_str).collect())
		.unwrap_or_default()
}

#[tokio::test]
async fn domain_lifecycle() {
	with_db(|fx| async move {
		let state = &fx.state;
		let (org, user) = fx.new_org_with_owner("crud").await;
		let label = fx.tag.replace('_', "-");
		let name = format!("send.{label}.example.test");
		seed_registrar_creation_date(&name, None);

		let input = parse_json::<CreateDomainBody>(
			format!(r#"{{"domain":"{name}","tls":"enforced"}}"#).as_bytes(),
		)
		.unwrap()
		.validate()
		.unwrap();

		// Create.
		let created = create_domain_controller(state, &org, &user, &input)
			.await
			.unwrap();
		let body = created.body.clone();
		assert_eq!(body, created.raw);
		assert_eq!(keys(&body), raw::CREATED_KEYS);
		assert_eq!(body["status"], "pending");
		assert_eq!(body["tls"], "enforced");
		assert_eq!(body["customReturnPath"], "inbound");
		assert_eq!(body["trackingSubdomain"], "link");
		assert_eq!(body["event"], "domain.create");
		let records = body["dnsRecords"].as_array().unwrap();
		assert_eq!(records.len(), 5);
		let mut names: Vec<&str> = records
			.iter()
			.map(|r| r["recordTypeName"].as_str().unwrap())
			.collect();
		names.sort_unstable();
		assert_eq!(names, ["CNAME", "DKIM", "DMARC", "MX", "SPF"]);
		assert_eq!(
			keys(&records[0]),
			[
				"id",
				"domainId",
				"organizationId",
				"userId",
				"recordType",
				"name",
				"status",
				"value",
				"ttl",
				"priority",
				"recordTypeName",
				"purpose",
				"domain",
				"fqdn",
				"verificationError",
				"deletedAt",
				"createdAt",
				"updatedAt",
			]
		);
		assert!(!created.raw.to_string().contains("PRIVATE KEY"));
		assert!(created.raw["dnsRecords"][0].get("fqdn").is_some());
		assert_eq!(created.raw["object"], "domain");
		let domain_id = body["id"].as_str().unwrap().to_string();
		assert!(domain_id.starts_with("domain_"));

		// Same name again (any case): 409.
		let upper = parse_json::<CreateDomainBody>(
			format!(r#"{{"domain":"{}"}}"#, name.to_uppercase()).as_bytes(),
		)
		.unwrap()
		.validate()
		.unwrap();
		let conflict = create_domain_controller(state, &org, &user, &upper)
			.await
			.unwrap_err();
		assert_eq!(conflict.status, 409);

		// www. and reserved names.
		let www = parse_json::<CreateDomainBody>(br#"{"domain":"www.example.test"}"#)
			.unwrap()
			.validate()
			.unwrap();
		let err = create_domain_controller(state, &org, &user, &www)
			.await
			.unwrap_err();
		assert_eq!(err.status, 400);
		assert!(err.body.message.starts_with("Domains starting with 'www.'"));

		// Get: the age cap from Reloop's own date.
		let got = serde_json::to_value(
			get_domain_controller(state, &org, &domain_id)
				.await
				.unwrap(),
		)
		.unwrap();
		assert_eq!(got["source"], "reloop");
		assert_eq!(got["ageDays"], 0);
		assert_eq!(got["dailyCap"], 20);
		assert_eq!(got["sentToday"], 0);
		assert_eq!(got["remaining"], 20);
		assert_eq!(got["registrarCreatedAt"], Value::Null);
		assert_eq!(got["dailyCapOverride"], Value::Null);
		assert_eq!(got["smtpProviderId"], Value::Null);
		assert_eq!(got["event"], "domain.get");
		assert!(got.get("sentCount").is_none());
		let missing = get_domain_controller(state, &org, "domain_missing")
			.await
			.unwrap_err();
		assert_eq!(missing.status, 404);

		// List.
		let list = list_for(state, &org, "").await;
		assert_eq!(list["total"], 1);
		assert_eq!(list["page"], 1);
		assert_eq!(list["limit"], 10);
		assert_eq!(list["hasMore"], false);
		assert_eq!(list["nextCursor"], Value::Null);
		assert_eq!(list["event"], DOMAIN_LIST_EVENT);
		let item = &list["domains"][0];
		assert_eq!(item["sentCount"], 0);
		assert_eq!(item["receivedCount"], 0);
		assert!(item.get("event").is_none());
		assert_eq!(list_for(state, &org, "status=active").await["total"], 0);
		assert_eq!(
			list_for(state, &org, &format!("q={}", label.to_uppercase())).await["total"],
			1
		);

		// Update: tracking off resets the tracking CNAME.
		let body: UpdateDomainBody =
			parse_json(br#"{"click_tracking":false,"open_tracking":false}"#).unwrap();
		let updated = update_domain_controller(state, &domain_id, &org, &body)
			.await
			.unwrap();
		let updated_body = serde_json::to_value(&updated.body).unwrap();
		assert_eq!(updated_body["isClickTrackingEnabled"], false);
		assert_eq!(updated_body["smtpProviderId"], Value::Null);
		assert!(updated_body.get("sendingBlockedAt").is_none());
		assert_eq!(updated_body["event"], "domain.update");
		assert_eq!(updated.raw, updated_body);
		let body: UpdateDomainBody = parse_json(br#"{"smtp_provider_id":"smtp_missing"}"#).unwrap();
		let err = update_domain_controller(state, &domain_id, &org, &body)
			.await
			.unwrap_err();
		assert_eq!(err.status, 404);
		assert_eq!(err.body.message, "SMTP provider not found");

		// Delete, then it is gone.
		let deleted = delete_domain_controller(state, &domain_id, &org)
			.await
			.unwrap();
		let deleted_body = serde_json::to_value(&deleted.body).unwrap();
		assert_eq!(deleted_body["event"], "domain.delete");
		// The audit hook recorded the response body (normalized in place).
		assert_eq!(deleted.raw, deleted_body);
		assert_eq!(
			get_domain_controller(state, &org, &domain_id)
				.await
				.unwrap_err()
				.status,
			404
		);
		assert_eq!(
			delete_domain_controller(state, &domain_id, &org)
				.await
				.unwrap_err()
				.status,
			404
		);

		// Create again: the deleted row comes back.
		let revived = create_domain_controller(state, &org, &user, &input)
			.await
			.unwrap();
		let revived_body = revived.body.clone();
		assert_eq!(keys(&revived_body), raw::UNDELETED_KEYS);
		assert_eq!(revived_body["id"], domain_id.as_str());
		assert_eq!(revived_body["event"], "domain.undelete");
		assert!(revived_body.get("sendingBlockedAt").is_none());
		assert_eq!(revived_body["dnsRecords"].as_array().unwrap().len(), 5);
		assert_eq!(revived_body["isClickTrackingEnabled"], true);
	})
	.await;
}

async fn list_for(state: &crate::state::AppState, org: &str, query: &str) -> Value {
	let parsed: DomainQuery = crate::extract::parse_query(query).unwrap();
	let params = super::list::validate(&parsed).unwrap();
	serde_json::to_value(
		list_domains_controller(state, org, &parsed, params)
			.await
			.unwrap(),
	)
	.unwrap()
}

/// One request through the app as `main.rs` builds it.
async fn call(
	state: &crate::state::AppState,
	cookie: &str,
	method: &str,
	path: &str,
	body: Option<&str>,
) -> (axum::http::StatusCode, Value, axum::http::HeaderMap) {
	use axum::{
		body::{Body, to_bytes},
		http::{Request, header},
	};
	use tower::ServiceExt;

	let mut request = Request::builder()
		.method(method)
		.uri(format!("{}{path}", crate::app::PREFIX))
		.header("user-agent", "domain-test")
		.header(header::COOKIE, cookie);
	if body.is_some() {
		request = request.header(header::CONTENT_TYPE, "application/json");
	}
	let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
	let response = crate::test_support::router(state.clone())
		.oneshot(request.body(body).unwrap())
		.await
		.unwrap();
	let status = response.status();
	let headers = response.headers().clone();
	let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
		.await
		.unwrap();
	(
		status,
		serde_json::from_slice(&bytes).unwrap_or(Value::Null),
		headers,
	)
}

#[tokio::test]
async fn routes_over_http() {
	use axum::http::StatusCode;
	use reloop_service::auth::keys::{SESSION_CACHE_REDIS_PREFIX, session_token_cache_key};
	use serde_json::json;

	with_db(|fx| async move {
		let state = &fx.state;
		let (org, user) = fx.new_org_with_owner("http").await;
		let token = format!("{}http", fx.tag.replace('_', ""));
		let cache = state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 60);
		cache
			.set(
				&session_token_cache_key(&token),
				&json!({
					"userId": user,
					"organizationId": org,
					"platformRole": "user",
					"authType": "session",
				}),
				Some(60),
			)
			.await;
		let cookie = format!("reloop.session_token={token}.sig");
		let name = format!("http.{}.example.test", fx.tag.replace('_', "-"));
		seed_registrar_creation_date(&name, None);

		// Body validation: 422 (and 422 for no body at all).
		let (status, _, _) = call(
			state,
			&cookie,
			"POST",
			"/v1/create",
			Some(r#"{"domain":"x"}"#),
		)
		.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, _, _) = call(state, &cookie, "POST", "/v1/create", None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, _, _) = call(state, &cookie, "GET", "/v1/list?limit=abc", None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, body, _) = call(state, &cookie, "GET", "/v1/list?cursor=nope", None).await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(body["message"], "Invalid cursor");

		// Create: 200 with the controller's object, route-limit headers.
		let (status, created, headers) = call(
			state,
			&cookie,
			"POST",
			"/v1/create",
			Some(&format!(r#"{{"domain":"{name}"}}"#)),
		)
		.await;
		assert_eq!(status, StatusCode::OK, "{created}");
		assert_eq!(keys(&created), raw::CREATED_KEYS);
		assert!(headers.contains_key("ratelimit-limit"));
		let id = created["id"].as_str().unwrap().to_string();

		let (status, got, _) = call(state, &cookie, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got["object"], "domain");
		assert_eq!(got["event"], "domain.get");

		let (status, list, _) = call(state, &cookie, "GET", "/v1/list?limit=1", None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(list["total"], 1);
		assert_eq!(list["limit"], 1);

		let (status, ns, _) = call(
			state,
			&cookie,
			"GET",
			&format!("/v1/nameservers/{id}"),
			None,
		)
		.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(ns["object"], "domain_nameservers");
		assert_eq!(ns["domainId"], id.as_str());
		assert_eq!(
			keys(&ns),
			[
				"object",
				"domainId",
				"domain",
				"nameservers",
				"dnsProvider",
				"event"
			]
		);

		let (status, _, _) = call(state, &cookie, "PATCH", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let (status, updated, _) = call(
			state,
			&cookie,
			"PATCH",
			&format!("/v1/{id}"),
			Some(r#"{"tls":"enforced"}"#),
		)
		.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(updated["tls"], "enforced");

		let (status, deleted, _) = call(state, &cookie, "DELETE", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(deleted["event"], "domain.delete");
		let (status, _, _) = call(state, &cookie, "GET", &format!("/v1/{id}"), None).await;
		assert_eq!(status, StatusCode::NOT_FOUND);

		cache.delete(&session_token_cache_key(&token)).await;
	})
	.await;
}
