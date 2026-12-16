//! Exports and the preference center against the local stack (Postgres,
//! Redis, MinIO, NATS). Each test makes its own organizations, users and
//! contacts and deletes them afterwards, even when it panics. When the
//! stack is unreachable the tests print a note and pass.

use std::{future::Future, sync::Arc, time::Duration};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use be_contacts::{
	app::PREFIX,
	config::Config,
	export::{storage, token},
	routes,
	state::AppState,
};
use reloop_service::unsubscribe::sign_preferences_token_expiring;
use serde_json::{Value, json};
use tower::ServiceExt;

struct Fixture {
	state: AppState,
	suffix: String,
	/// The organization whose contacts are exported.
	org: String,
	/// Another organization, for cross-tenant checks.
	other_org: String,
	/// Member of `org`.
	member: String,
	/// Member of `other_org` only.
	outsider: String,
	contacts: Vec<String>,
	channel: String,
}

async fn with_fixture<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let Ok(state) = be_contacts::build_state(Arc::new(Config::from_env())) else {
		return;
	};
	if state.redis.ping().await.is_err() || reloop_service::db::ping(&state.db).await.is_err() {
		eprintln!("skipping: local Postgres / Redis not reachable");
		return;
	}
	let suffix = cuid2::create_id();
	let fixture = Arc::new(Fixture {
		org: format!("org_rs_exp_{suffix}"),
		other_org: format!("org_rs_exp2_{suffix}"),
		member: format!("user_rs_exp_{suffix}"),
		outsider: format!("user_rs_exp2_{suffix}"),
		contacts: (0..3).map(|i| format!("con_rs_exp_{i}_{suffix}")).collect(),
		channel: format!("chn_rs_exp_{suffix}"),
		suffix,
		state,
	});
	fixture.insert().await;
	let outcome = tokio::spawn(test(fixture.clone())).await;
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

	async fn insert(&self) {
		for (org, user) in [(&self.org, &self.member), (&self.other_org, &self.outsider)] {
			self.exec("INSERT INTO organization (id, name, slug, created_at) VALUES ($1, 'Rust export test', $1, now())", &[org])
				.await;
			self.exec(
				"INSERT INTO \"user\" (id, name, email) VALUES ($1, 'Test', $1 || '@example.test')",
				&[user],
			)
			.await;
			self.exec(
				"INSERT INTO member (id, organization_id, user_id, role, created_at) VALUES ('mem_' || $2, $1, $2, 'owner', now())",
				&[org, user],
			)
			.await;
		}
		let rows = [
			("a@example.test", "=HYPERLINK(\"http://x\")", "subscribed"),
			("b@example.test", "Bob", "subscribed"),
			("c@example.test", "Carol", "blocked"),
		];
		for (id, (email, first, status)) in self.contacts.iter().zip(rows) {
			self.exec(
				"INSERT INTO contact (id, email, first_name, status, organization_id, user_id) \
				 VALUES ($1, $2, $3, $4::contact_status, $5, $6)",
				&[id, email, first, status, &self.org, &self.member],
			)
			.await;
		}
		self.exec(
			"INSERT INTO channel (id, name, organization_id, user_id, visibility) VALUES ($1, 'News', $2, $3, 'public')",
			&[&self.channel, &self.org, &self.member],
		)
		.await;
		self.exec(
			"INSERT INTO channel_subscription (id, contact_id, channel_id, organization_id, status) \
			 VALUES ('sub_' || $1, $1, $2, $3, 'enrolled')",
			&[&self.contacts[0], &self.channel, &self.org],
		)
		.await;
	}

	async fn cleanup(&self) {
		for org in [&self.org, &self.other_org] {
			let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
				.bind(org)
				.execute(&self.state.db)
				.await;
		}
		for user in [&self.member, &self.outsider] {
			let _ = sqlx::query("DELETE FROM \"user\" WHERE id = $1")
				.bind(user)
				.execute(&self.state.db)
				.await;
		}
		let cutoff = chrono::Utc::now() + chrono::Duration::hours(1);
		let prefix = format!("{}{}/", storage::PREFIX, self.org);
		let _ = self
			.state
			.storage
			.delete_older_than(&prefix, cutoff, |_| true)
			.await;
	}

	/// Only this suite's modules, mounted as `routes::router` mounts them,
	/// so the suite does not depend on the other route modules.
	fn app(&self) -> Router {
		let api = Router::new()
			.merge(routes::export::router())
			.nest("/v1", routes::export::router())
			.nest("/v1/preferences", routes::preferences::router());
		Router::new()
			.nest(PREFIX, api)
			.with_state(self.state.clone())
	}

	/// A session cookie for `user` with `org` active, via the session cache.
	async fn session(&self, user: &str, org: &str) -> String {
		let token = format!("tok{}{}", self.suffix, user.len() + org.len());
		let ctx = json!({"userId": user, "organizationId": org, "platformRole": null, "authType": "session"});
		self.state
			.redis
			.cache("reloop-session", 60)
			.set_strict(&format!("session:token:{token}"), &ctx, Some(60))
			.await
			.unwrap();
		format!("reloop.session_token={token}.sig")
	}

	fn ip(&self) -> String {
		// A per-test client IP so per-IP route limits never collide.
		let n = self
			.suffix
			.bytes()
			.fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
		format!("10.{}.{}.{}", n % 250, (n / 250) % 250, (n / 62_500) % 250)
	}

	async fn send(&self, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
		let response = self.app().oneshot(request).await.unwrap();
		let status = response.status();
		let headers = response.headers().clone();
		let body = to_bytes(response.into_body(), 64 * 1024 * 1024)
			.await
			.unwrap()
			.to_vec();
		(status, headers, body)
	}

	fn request(&self, method: &str, path: &str) -> axum::http::request::Builder {
		Request::builder()
			.method(method)
			.uri(format!("{PREFIX}{path}"))
			.header("x-forwarded-for", self.ip())
	}

	async fn status_of(&self, contact: &str) -> String {
		sqlx::query_scalar("SELECT status::text FROM contact WHERE id = $1")
			.bind(contact)
			.fetch_one(&self.state.db)
			.await
			.unwrap()
	}

	async fn enrollment(&self, contact: &str) -> Option<String> {
		sqlx::query_scalar(
			"SELECT status::text FROM channel_subscription WHERE contact_id = $1 AND channel_id = $2",
		)
		.bind(contact)
		.bind(&self.channel)
		.fetch_optional(&self.state.db)
		.await
		.unwrap()
	}

	fn preference_token(&self, contact: &str, expires_at_ms: i64) -> String {
		sign_preferences_token_expiring(
			contact,
			&self.org,
			expires_at_ms,
			&self.state.config.preferences_secret,
		)
	}
}

fn json_body(body: &[u8]) -> Value {
	serde_json::from_slice(body).unwrap()
}

const FUTURE: i64 = 9_999_999_999_999;

#[tokio::test]
async fn one_click_unsubscribes_and_never_lifts_a_block() {
	with_fixture(async |f: Arc<Fixture>| {
		// An expired but signed token still unsubscribes (old mail).
		let expired = f.preference_token(&f.contacts[0], 1);
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{expired}"))
			.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
			.body(Body::from("List-Unsubscribe=One-Click"))
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(json_body(&body), json!({"success": true}));
		assert_eq!(f.status_of(&f.contacts[0]).await, "unsubscribed");
		assert_eq!(
			f.enrollment(&f.contacts[0]).await.as_deref(),
			Some("unenrolled")
		);

		// Idempotent.
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{expired}"))
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::OK);

		// Blocked stays blocked.
		let blocked = f.preference_token(&f.contacts[2], FUTURE);
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{blocked}"))
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::OK);
		assert_eq!(f.status_of(&f.contacts[2]).await, "blocked");

		// Unknown contacts get success; forged tokens 400 (not 401).
		let unknown = f.preference_token("con_nobody", FUTURE);
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{unknown}"))
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::OK);
		let forged =
			sign_preferences_token_expiring(&f.contacts[1], &f.org, FUTURE, "not-the-secret");
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{forged}"))
			.body(Body::empty())
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(json_body(&body)["message"], "Invalid unsubscribe token");
		assert_eq!(f.status_of(&f.contacts[1]).await, "subscribed");

		// An export token (same secret when EXPORT_DOWNLOAD_SECRET is unset)
		// never unsubscribes.
		let export = token::sign("exp_x", &f.org, FUTURE, &f.state.config.preferences_secret);
		let request = f
			.request("POST", &format!("/v1/preferences/one-click/{export}"))
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::BAD_REQUEST);
	})
	.await;
}

#[tokio::test]
async fn preference_center_reads_and_updates() {
	with_fixture(async |f: Arc<Fixture>| {
		let token = f.preference_token(&f.contacts[1], FUTURE);
		let request = f
			.request("GET", &format!("/v1/preferences/data?token={token}"))
			.body(Body::empty())
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK);
		let data = json_body(&body);
		assert_eq!(data["contact"]["email"], "b@example.test");
		assert_eq!(data["organization"]["name"], "Rust export test");
		assert_eq!(data["organization"]["logo"], Value::Null);
		assert_eq!(data["channels"][0]["id"], f.channel.as_str());
		assert_eq!(data["channels"][0]["status"], "none");
		assert_eq!(data["channels"][0]["defaultSubscription"], "opt_in");

		// The page shows the organization's own logo once it has one.
		let logo = "https://cdn.example.test/uploads/logo.png";
		f.exec(
			"UPDATE organization SET logo = $2 WHERE id = $1",
			&[&f.org, logo],
		)
		.await;
		let request = f
			.request("GET", &format!("/v1/preferences/data?token={token}"))
			.body(Body::empty())
			.unwrap();
		let (_, _, body) = f.send(request).await;
		assert_eq!(json_body(&body)["organization"]["logo"], logo);

		// Expired tokens cannot read preferences.
		let expired = f.preference_token(&f.contacts[1], 1);
		let request = f
			.request("GET", &format!("/v1/preferences/data?token={expired}"))
			.body(Body::empty())
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
		assert_eq!(
			json_body(&body)["why"],
			"Invalid or expired preferences token"
		);

		let request = f
			.request("POST", "/v1/preferences/update")
			.header(header::CONTENT_TYPE, "application/json")
			.body(Body::from(
				json!({"token": token, "channelId": f.channel, "subscribe": true}).to_string(),
			))
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
		assert_eq!(
			json_body(&body),
			json!({"success": true, "channelId": f.channel, "status": "enrolled"})
		);
		assert_eq!(
			f.enrollment(&f.contacts[1]).await.as_deref(),
			Some("enrolled")
		);

		let request = f
			.request("POST", "/v1/preferences/unsubscribe-all")
			.header(header::CONTENT_TYPE, "application/json")
			.body(Body::from(json!({"token": token}).to_string()))
			.unwrap();
		let (status, _, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(
			json_body(&body),
			json!({"success": true, "updatedCount": 1})
		);
		assert_eq!(f.status_of(&f.contacts[1]).await, "unsubscribed");
		assert_eq!(
			f.enrollment(&f.contacts[1]).await.as_deref(),
			Some("unenrolled")
		);
	})
	.await;
}

#[tokio::test]
async fn streamed_export_is_neutralised_and_scoped() {
	with_fixture(async |f: Arc<Fixture>| {
		let cookie = f.session(&f.member, &f.org).await;
		let request = f
			.request("GET", "/v1/export?status=subscribed")
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		let (status, headers, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
		assert_eq!(headers["x-total-count"], "2");
		assert_eq!(headers[header::CACHE_CONTROL], "no-store");
		let csv = String::from_utf8(body).unwrap();
		let lines: Vec<&str> = csv.lines().collect();
		assert_eq!(
			lines[0],
			"Email,First Name,Last Name,Status,Created At,Updated At"
		);
		assert_eq!(lines.len(), 3);
		assert!(
			lines[1]
				.starts_with(r#""a@example.test","'=HYPERLINK(""http://x"")","","subscribed","#),
			"{}",
			lines[1]
		);

		// The lock was released: a second export runs.
		let request = f
			.request("GET", "/v1/export")
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		let (status, headers, _) = f.send(request).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(headers["x-total-count"], "3");

		let request = f
			.request("GET", "/v1/export?status=nope")
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::UNPROCESSABLE_ENTITY);

		// Another organization sees none of these contacts.
		let outsider = f.session(&f.outsider, &f.other_org).await;
		let request = f
			.request("GET", "/v1/export")
			.header(header::COOKIE, &outsider)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::NOT_FOUND);
	})
	.await;
}

#[tokio::test]
async fn emailed_export_downloads_for_members_only() {
	with_fixture(async |f: Arc<Fixture>| {
		if f.state.storage.head_bucket().await.is_err() {
			eprintln!("skipping: MinIO not reachable");
			return;
		}
		let cookie = f.session(&f.member, &f.org).await;
		let request = f
			.request("POST", "/v1/export/email")
			.header(header::COOKIE, &cookie)
			.header(header::CONTENT_TYPE, "application/json")
			.body(Body::from("{}"))
			.unwrap();
		let (status, headers, body) = f.send(request).await;
		assert_eq!(
			status,
			StatusCode::ACCEPTED,
			"{}",
			String::from_utf8_lossy(&body)
		);
		let accepted = json_body(&body);
		let export_id = accepted["exportId"].as_str().unwrap().to_string();
		assert_eq!(
			headers[header::LOCATION],
			format!("/api/contacts/v1/exports/{export_id}").as_str()
		);
		assert_eq!(headers[header::RETRY_AFTER], "5");
		assert_eq!(accepted["totalRows"], 3);
		assert_eq!(accepted["recipient"], format!("{}@example.test", f.member));

		// Poll until the job finishes.
		let mut job = Value::Null;
		for _ in 0..100 {
			let request = f
				.request("GET", &format!("/v1/exports/{export_id}"))
				.header(header::COOKIE, &cookie)
				.body(Body::empty())
				.unwrap();
			let (status, _, body) = f.send(request).await;
			assert_eq!(status, StatusCode::OK);
			job = json_body(&body);
			if job["status"] != "queued" && job["status"] != "processing" {
				break;
			}
			tokio::time::sleep(Duration::from_millis(100)).await;
		}
		assert_eq!(job["status"], "ready", "{job}");
		assert_eq!(job["object"], "contact_export");

		// Another organization's caller cannot see the job.
		let outsider = f.session(&f.outsider, &f.other_org).await;
		let request = f
			.request("GET", &format!("/v1/exports/{export_id}"))
			.header(header::COOKIE, &outsider)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::NOT_FOUND);

		let link = token::sign(
			&export_id,
			&f.org,
			FUTURE,
			&f.state.config.export_download_secret,
		);
		let path = format!("/export/download?token={link}");

		// Member: the file. The outsider's session names the export's org as
		// active, but membership decides.
		let request = f
			.request("GET", &path)
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		let (status, headers, body) = f.send(request).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
		let csv = String::from_utf8(body).unwrap();
		assert_eq!(csv.lines().count(), 4);
		assert!(csv.contains("\"'=HYPERLINK"));

		let spoofed = f.session(&f.outsider, &f.org).await;
		let request = f
			.request("GET", &path)
			.header(header::COOKIE, &spoofed)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::FORBIDDEN);

		// Signed out: browsers go to the login, API clients get 401.
		let request = f
			.request("GET", &path)
			.header(header::ACCEPT, "text/html")
			.body(Body::empty())
			.unwrap();
		let (status, headers, _) = f.send(request).await;
		assert_eq!(status, StatusCode::FOUND);
		let location = headers[header::LOCATION].to_str().unwrap();
		assert!(
			location.starts_with(
				"/dashboard/login?redirectTo=%2Fapi%2Fcontacts%2Fexport%2Fdownload%3Ftoken%3D"
			),
			"{location}"
		);
		let request = f.request("GET", &path).body(Body::empty()).unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::UNAUTHORIZED);

		// Bad or missing tokens.
		let request = f
			.request("GET", "/export/download?token=x.y")
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::GONE);
		let request = f
			.request("GET", "/export/download")
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::BAD_REQUEST);
		// A preference token is not a download link.
		let preference = f.preference_token(&f.contacts[0], FUTURE);
		let request = f
			.request("GET", &format!("/export/download?token={preference}"))
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::GONE);
		// A valid link to a file that is gone.
		let gone = token::sign(
			"exp_missing",
			&f.org,
			FUTURE,
			&f.state.config.export_download_secret,
		);
		let request = f
			.request("GET", &format!("/export/download?token={gone}"))
			.header(header::COOKIE, &cookie)
			.body(Body::empty())
			.unwrap();
		assert_eq!(f.send(request).await.0, StatusCode::GONE);
	})
	.await;
}
