//! Fixtures for tests against the local stack (`bun docker:up`), shared by
//! every route group's tests.
//!
//! Rows are namespaced with a per-test tag and removed afterwards, even when
//! the test panics. Tests skip (and pass) when Postgres is down:
//!
//! ```ignore
//! #[tokio::test]
//! async fn creates_a_domain() {
//!     test_support::with_db(|fx| async move {
//!         let (org, user) = fx.new_org_with_owner("a").await;
//!         // ... call a handler or service fn with &fx.state ...
//!     })
//!     .await;
//! }
//! ```
//!
//! For HTTP-level tests, [`router`] builds the app exactly as `main.rs` does
//! (prefix, middleware) over a state; send requests with
//! `tower::ServiceExt::oneshot`. Session / API key auth goes through Redis:
//! seed `reloop-session:session:token:<token>` (see `RUST.md`) or use the
//! internal headers (`x-internal-secret: test-internal-secret`,
//! `x-user-id`, `x-organization-id`) for `AuthKeyInternal` routes.

use std::{
	future::Future,
	sync::{Arc, Mutex},
};

use axum::Router;
use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};

use crate::{
	app::{PER_IP_EXEMPT_PATHS, PREFIX},
	config::Config,
	state::AppState,
};

/// A state over the test config (internal secret `test-internal-secret`)
/// whose connections are lazy, so building it never fails.
pub fn test_state() -> AppState {
	crate::build_state(Arc::new(Config::for_tests())).expect("state builds")
}

/// The app as `main.rs` builds it, over `state`.
pub fn router(state: AppState) -> Router {
	let limiter = RateLimit::from_env_with_per_ip_exempt_paths(
		Redis::open(&state.config.redis_url).expect("redis url"),
		&PER_IP_EXEMPT_PATHS,
	);
	reloop_service::server::build(
		PREFIX,
		reloop_service::middleware::idempotency::Idempotency::new(&state.redis)
			.layer(crate::app::router()),
		limiter,
		state,
	)
}

/// Whether the local Postgres answers (checked once per test binary).
pub async fn db_reachable(state: &AppState) -> bool {
	static REACHABLE: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
	*REACHABLE
		.get_or_init(|| async { reloop_service::db::ping(&state.db).await.is_ok() })
		.await
}

pub struct Fixture {
	pub state: AppState,
	/// Prefix of every id this fixture creates.
	pub tag: String,
	orgs: Mutex<Vec<String>>,
	users: Mutex<Vec<String>>,
}

/// Runs `test` against the local Postgres, and always removes what it
/// created. Skips when Postgres is down.
pub async fn with_db<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	let state = test_state();
	if !db_reachable(&state).await {
		eprintln!("skipping: local Postgres not reachable");
		return;
	}
	let fixture = Arc::new(Fixture {
		state,
		tag: format!("domtest_{}", &cuid2::create_id()[..10]),
		orgs: Mutex::default(),
		users: Mutex::default(),
	});
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	pub async fn new_user(&self, label: &str) -> String {
		let id = format!("{}_{label}", self.tag);
		sqlx::query(
			r#"INSERT INTO "user" (id, name, email, created_at, updated_at)
			VALUES ($1, $1, $1 || '@example.test', now(), now())"#,
		)
		.bind(&id)
		.execute(&self.state.db)
		.await
		.expect("insert user");
		self.users.lock().unwrap().push(id.clone());
		id
	}

	pub async fn new_org(&self, label: &str) -> String {
		let id = format!("{}_{label}", self.tag);
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, $1, $1, now())",
		)
		.bind(&id)
		.execute(&self.state.db)
		.await
		.expect("insert organization");
		self.orgs.lock().unwrap().push(id.clone());
		id
	}

	/// An organization and a user who owns it: `(organization_id, user_id)`.
	pub async fn new_org_with_owner(&self, label: &str) -> (String, String) {
		let org = self.new_org(label).await;
		let user = self.new_user(label).await;
		sqlx::query(
			"INSERT INTO member (id, organization_id, user_id, role, created_at) \
			 VALUES ($1, $2, $3, 'owner', now())",
		)
		.bind(format!("{org}_{user}"))
		.bind(&org)
		.bind(&user)
		.execute(&self.state.db)
		.await
		.expect("insert member");
		(org, user)
	}

	async fn cleanup(&self) {
		let db = &self.state.db;
		let orgs = self.orgs.lock().unwrap().clone();
		let users = self.users.lock().unwrap().clone();
		// Organizations cascade their members, domains, DNS records, SMTP
		// providers, mailboxes and email logs.
		let _ = sqlx::query("DELETE FROM organization WHERE id = ANY($1)")
			.bind(&orgs)
			.execute(db)
			.await;
		let _ = sqlx::query(r#"DELETE FROM "user" WHERE id = ANY($1)"#)
			.bind(&users)
			.execute(db)
			.await;
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn fixture_creates_and_removes_rows() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("a").await;
			assert!(org.starts_with("domtest_") && user.ends_with("_a"));
		})
		.await;
	}
}
