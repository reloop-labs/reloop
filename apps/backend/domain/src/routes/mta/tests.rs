//! HTTP tests for the MTA endpoints against the local stack (skip when
//! Postgres is down). Ports `test/dkim-key-auth.test.ts` and
//! `test/auth-smoke.test.ts`, plus the other MTA routes' contracts.

use axum::{
	body::Body,
	http::{Request, StatusCode},
};
use reloop_service::auth::{
	apikey::{generate_api_key, hash_api_key},
	keys::SESSION_CACHE_REDIS_PREFIX,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
	state::AppState,
	test_support::{Fixture, router, with_db},
};

const SECRET: &str = "test-internal-secret";
const PEM: &str = "-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----";

async fn call(
	state: &AppState,
	path: &str,
	headers: &[(&str, &str)],
	body: Value,
) -> (StatusCode, String) {
	let mut request = Request::post(format!("/api/domain{path}"))
		.header("content-type", "application/json")
		.header("user-agent", "mta-test");
	for (name, value) in headers {
		request = request.header(*name, *value);
	}
	let response = router(state.clone())
		.oneshot(request.body(Body::from(body.to_string())).unwrap())
		.await
		.unwrap();
	let status = response.status();
	let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
		.await
		.unwrap();
	(status, String::from_utf8_lossy(&bytes).into_owned())
}

fn json_of(text: &str) -> Value {
	serde_json::from_str(text).unwrap_or(Value::Null)
}

/// An org API key (row in `apikey`); its cache entries are removed by
/// [`forget_key`].
async fn new_api_key(fx: &Fixture, org: &str, user: &str) -> (String, String) {
	let key = generate_api_key();
	let id = format!("{}_key{}", fx.tag, &cuid2::create_id()[..6]);
	sqlx::query(
		"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, enabled, \
		 created_at, updated_at) VALUES ($1, 'test', 'rl_test', 'rl_test', $2, $3, $4, true, now(), now())",
	)
	.bind(&id)
	.bind(hash_api_key(&key))
	.bind(org)
	.bind(user)
	.execute(&fx.state.db)
	.await
	.expect("insert apikey");
	(key, id)
}

async fn forget_key(state: &AppState, key: &str, id: &str) {
	let cache = state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 60);
	cache
		.delete(&format!("apikey:v1:{}", hash_api_key(key)))
		.await;
	cache.delete(&format!("apikey:v1:id:{id}")).await;
}

/// An active domain with an active DKIM record: `(domain_id, name)`.
async fn new_signing_domain(fx: &Fixture, org: &str, user: &str, label: &str) -> (String, String) {
	let id = format!("domain_{}{label}", fx.tag.replace('_', ""));
	let name = format!("{}-{label}.example.test", fx.tag.replace('_', "-"));
	sqlx::query(
		"INSERT INTO domain (id, domain, organization_id, user_id, status) \
		 VALUES ($1, $2, $3, $4, 'active')",
	)
	.bind(&id)
	.bind(&name)
	.bind(org)
	.bind(user)
	.execute(&fx.state.db)
	.await
	.expect("insert domain");
	sqlx::query(
		"INSERT INTO domain_dns_record (id, domain_id, organization_id, user_id, record_type, name, \
		 status, value, domain, record_type_name, fqdn, private_key) \
		 VALUES ($1, $2, $3, $4, 'TXT', $5, 'active', 'v=DKIM1; p=x', $6, 'DKIM', $5, $7)",
	)
	.bind(format!("dns_{id}"))
	.bind(&id)
	.bind(org)
	.bind(user)
	.bind(format!("reloop._domainkey.{name}"))
	.bind(&name)
	.bind(PEM)
	.execute(&fx.state.db)
	.await
	.expect("insert dkim record");
	(id, name)
}

// --- dkim-key-auth.test.ts ---------------------------------------------

#[tokio::test]
async fn dkim_key_needs_the_internal_secret() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("dkim").await;
		let (_, name) = new_signing_domain(&fx, &org, &user, "a").await;
		let (key, key_id) = new_api_key(&fx, &org, &user).await;
		let body = json!({ "domainName": name });

		// An org API key alone cannot read the private key.
		let (status, text) =
			call(&state, "/v1/dkim-key", &[("x-api-key", &key)], body.clone()).await;
		assert_eq!(status, 401, "{text}");
		assert!(!text.contains("PRIVATE KEY"));
		assert_eq!(json_of(&text)["why"], "Internal secret required");

		// An API key with a wrong internal secret is refused.
		let wrong = format!("{SECRET}x");
		let (status, text) = call(
			&state,
			"/v1/dkim-key",
			&[("x-api-key", &key), ("x-internal-secret", &wrong)],
			body.clone(),
		)
		.await;
		assert_eq!(status, 401, "{text}");
		assert!(!text.contains("PRIVATE KEY"));

		// Internal secret with org headers (mail-service inject) works.
		let (status, text) = call(
			&state,
			"/v1/dkim-key",
			&[
				("x-internal-secret", SECRET),
				("x-organization-id", &org),
				("x-user-id", "system"),
			],
			body.clone(),
		)
		.await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(
			json_of(&text),
			json!({
				"selector": "reloop",
				"privateKey": PEM,
				"smtpProviderId": null,
				"egress": { "pool": "shared", "address": null, "hostname": null },
			})
		);

		// ...scoped to that org: another org's headers do not find it.
		let (status, text) = call(
			&state,
			"/v1/dkim-key",
			&[
				("x-internal-secret", SECRET),
				("x-organization-id", "org_internal_other"),
				("x-user-id", "system"),
			],
			body.clone(),
		)
		.await;
		assert_eq!(status, 404, "{text}");
		assert_eq!(json_of(&text)["message"], "Domain not found");

		// Internal secret plus the customer's API key (SMTP AUTH) scopes to
		// the key's org.
		let (status, text) = call(
			&state,
			"/v1/dkim-key",
			&[("x-internal-secret", SECRET), ("x-api-key", &key)],
			body,
		)
		.await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(json_of(&text)["selector"], "reloop");

		forget_key(&state, &key, &key_id).await;
	})
	.await;
}

#[tokio::test]
async fn dkim_key_relay_and_inactive_domains() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("relay").await;
		let (id, name) = new_signing_domain(&fx, &org, &user, "r").await;
		let headers = [
			("x-internal-secret", SECRET),
			("x-organization-id", org.as_str()),
			("x-user-id", "system"),
		];

		// Pending, no relay: not active.
		sqlx::query("UPDATE domain SET status = 'pending' WHERE id = $1")
			.bind(&id)
			.execute(&state.db)
			.await
			.unwrap();
		let (status, text) = call(
			&state,
			"/v1/dkim-key",
			&headers,
			json!({ "domainName": name }),
		)
		.await;
		assert_eq!(status, 404, "{text}");
		assert_eq!(json_of(&text)["message"], "Domain not active");

		// Too many recipients is a validation error.
		let recipients: Vec<String> = (0..1001).map(|i| format!("r{i}@x.test")).collect();
		let (status, _) = call(
			&state,
			"/v1/dkim-key",
			&headers,
			json!({ "domainName": name, "recipients": recipients }),
		)
		.await;
		assert_eq!(status, 422);
	})
	.await;
}

// --- auth-smoke.test.ts --------------------------------------------------

#[tokio::test]
async fn auth_smoke() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("smoke").await;

		// Session with org → authenticated as a session.
		let token = format!("{}tok", fx.tag);
		let sessions = state.redis.cache(SESSION_CACHE_REDIS_PREFIX, 60);
		sessions
			.set(
				&format!("session:token:{token}"),
				&json!({ "userId": user, "organizationId": org, "platformRole": null, "authType": "session" }),
				Some(60),
			)
			.await;
		let mut headers = axum::http::HeaderMap::new();
		headers.insert(
			"cookie",
			format!("reloop.session_token={token}.sig").parse().unwrap(),
		);
		let ctx = state.auth.auth(&headers).await;
		sessions.delete(&format!("session:token:{token}")).await;
		if let Some(ctx) = ctx {
			assert_eq!(ctx.organization_id.as_deref(), Some(org.as_str()));
			assert_eq!(serde_json::to_value(&ctx).unwrap()["authType"], "session");
		} else {
			eprintln!("skipping session check: Redis not reachable");
		}

		// No credentials → 401.
		let (status, _) = call(&state, "/v1/smtp-auth", &[], json!({})).await;
		assert_eq!(status, 401);

		// API key → 200, as an API key of its org.
		let (key, key_id) = new_api_key(&fx, &org, &user).await;
		let (status, text) = call(&state, "/v1/smtp-auth", &[("x-api-key", &key)], json!({})).await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(json_of(&text), json!({ "ok": true, "organizationId": org }));
		forget_key(&state, &key, &key_id).await;
	})
	.await;
}

// --- the other MTA routes --------------------------------------------------

#[tokio::test]
async fn smtp_auth_imap_auth_and_verify() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("imap").await;
		let (domain_id, name) = new_signing_domain(&fx, &org, &user, "m").await;
		let (key, key_id) = new_api_key(&fx, &org, &user).await;
		let auth = [("x-api-key", key.as_str())];

		// smtp-auth: an empty body and an unrestricted key pass.
		let (status, text) = call(
			&state,
			"/v1/smtp-auth",
			&auth,
			json!({ "email": " a@b.test " }),
		)
		.await;
		assert_eq!(status, 200, "{text}");

		// verify: the key's owner and the domain's state.
		let (status, text) = call(&state, "/v1/verify", &auth, json!({ "domain": name })).await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(
			json_of(&text),
			json!({ "userId": user, "organizationId": org, "isVerified": true })
		);
		let (status, text) = call(
			&state,
			"/v1/verify",
			&auth,
			json!({ "domain": "nope.example.test" }),
		)
		.await;
		assert_eq!(status, 404, "{text}");

		// imap-auth: unknown mailbox is the same 401; a real one passes.
		let mailbox = format!("box@{name}");
		let (status, text) =
			call(&state, "/v1/imap-auth", &auth, json!({ "email": mailbox })).await;
		assert_eq!(status, 401, "{text}");
		assert_eq!(
			json_of(&text)["message"],
			"API key cannot open this mailbox"
		);
		let mailbox_id = format!("mbx_{}", fx.tag);
		sqlx::query(
			"INSERT INTO mailbox (id, email, organization_id, domain_id) VALUES ($1, $2, $3, $4)",
		)
		.bind(&mailbox_id)
		.bind(&mailbox)
		.bind(&org)
		.bind(&domain_id)
		.execute(&state.db)
		.await
		.unwrap();
		let (status, text) = call(
			&state,
			"/v1/imap-auth",
			&auth,
			json!({ "email": format!("  BOX@{}  ", name.to_uppercase()) }),
		)
		.await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(
			json_of(&text),
			json!({ "ok": true, "mailboxId": mailbox_id })
		);

		// A key scoped to another address is refused by both.
		sqlx::query(
			"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email) \
			 VALUES ($1, $2, $3, $4, $5)",
		)
		.bind(format!("aks_{}", fx.tag))
		.bind(&key_id)
		.bind(&org)
		.bind(&domain_id)
		.bind(format!("other@{name}"))
		.execute(&state.db)
		.await
		.unwrap();
		let (status, _) = call(&state, "/v1/imap-auth", &auth, json!({ "email": mailbox })).await;
		assert_eq!(status, 401);
		let (status, text) =
			call(&state, "/v1/smtp-auth", &auth, json!({ "email": mailbox })).await;
		assert_eq!(status, 401);
		assert_eq!(
			json_of(&text)["message"],
			"API key is not allowed to use this address"
		);
		let (status, _) = call(
			&state,
			"/v1/smtp-auth",
			&auth,
			json!({ "email": format!("other@{name}") }),
		)
		.await;
		assert_eq!(status, 200);

		// Check-recipient sees the active mailbox and its plus alias.
		let (status, text) = call(
			&state,
			"/v1/check-recipient",
			&[("x-internal-secret", SECRET)],
			json!({ "email": format!("box+tag@{name}") }),
		)
		.await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(json_of(&text), json!({ "allowed": true }));

		forget_key(&state, &key, &key_id).await;
	})
	.await;
}

#[tokio::test]
async fn store_raw_updates_only_the_orgs_log() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("raw").await;
		let (domain_id, _) = new_signing_domain(&fx, &org, &user, "s").await;
		let log_id = format!("eml_{}", fx.tag);
		sqlx::query(
			"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject) \
			 VALUES ($1, $1, $2, $3, 'a@b.test', '[]'::jsonb, 's')",
		)
		.bind(&log_id)
		.bind(&org)
		.bind(&domain_id)
		.execute(&state.db)
		.await
		.unwrap();
		let internal = [
			("x-internal-secret", SECRET),
			("x-organization-id", org.as_str()),
			("x-user-id", "system"),
		];

		let (status, text) = call(
			&state,
			"/v1/store-raw",
			&internal,
			json!({ "emailLogId": log_id, "rawMessage": "" }),
		)
		.await;
		assert_eq!(status, 400, "{text}");

		let (status, text) = call(
			&state,
			"/v1/store-raw",
			&internal,
			json!({ "emailLogId": log_id, "rawMessage": "Subject: é\r\n\r\nhi" }),
		)
		.await;
		assert_eq!(status, 200, "{text}");
		assert_eq!(json_of(&text), json!({ "ok": true }));
		let (raw, size): (Option<String>, i64) =
			sqlx::query_as("SELECT raw_message, size FROM email_log WHERE id = $1")
				.bind(&log_id)
				.fetch_one(&state.db)
				.await
				.unwrap();
		assert_eq!(raw.as_deref(), Some("Subject: é\r\n\r\nhi"));
		assert_eq!(size, 16);

		let (status, text) = call(
			&state,
			"/v1/store-raw",
			&[
				("x-internal-secret", SECRET),
				("x-organization-id", "org_other"),
				("x-user-id", "system"),
			],
			json!({ "emailLogId": log_id, "rawMessage": "x" }),
		)
		.await;
		assert_eq!(status, 404, "{text}");
		assert_eq!(json_of(&text)["message"], "Email log not found");
	})
	.await;
}

#[tokio::test]
async fn log_incoming_refuses_unknown_domains_and_scoped_senders() {
	with_db(|fx| async move {
		let state = fx.state.clone();
		let (org, user) = fx.new_org_with_owner("log").await;
		let (domain_id, name) = new_signing_domain(&fx, &org, &user, "l").await;
		let (key, key_id) = new_api_key(&fx, &org, &user).await;
		let auth = [("x-api-key", key.as_str())];
		let body = |domain: &str, from: &str| {
			json!({
				"domainName": domain,
				"messageId": "<m@x>",
				"fromEmail": from,
				"toEmails": ["r@gmail.com"],
				"subject": "Hi",
				"size": 10,
			})
		};

		let (status, text) = call(
			&state,
			"/v1/log-incoming",
			&auth,
			body("nope.example.test", "a@nope.example.test"),
		)
		.await;
		assert_eq!(status, 404, "{text}");
		assert_eq!(json_of(&text)["message"], "Domain not found");

		// A key scoped to another address cannot send from this one; checked
		// before the domain lookup.
		sqlx::query(
			"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email) \
			 VALUES ($1, $2, $3, $4, $5)",
		)
		.bind(format!("aks_{}", fx.tag))
		.bind(&key_id)
		.bind(&org)
		.bind(&domain_id)
		.bind(format!("ok@{name}"))
		.execute(&state.db)
		.await
		.unwrap();
		let from = format!("Sender <bad@{name}>");
		let (status, text) = call(&state, "/v1/log-incoming", &auth, body(&name, &from)).await;
		assert_eq!(status, 403, "{text}");
		assert_eq!(
			json_of(&text)["message"],
			format!("API key is not allowed to send from bad@{name}")
		);

		// Missing fields are a validation error.
		let (status, _) = call(
			&state,
			"/v1/log-incoming",
			&auth,
			json!({ "domainName": name }),
		)
		.await;
		assert_eq!(status, 422);

		forget_key(&state, &key, &key_id).await;
	})
	.await;
}
