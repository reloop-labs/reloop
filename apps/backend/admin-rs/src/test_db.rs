//! Fixtures for tests that run admin actions against the local Postgres
//! (the port of `test/admin-db.test.ts`), shared by every group's tests.
//!
//! Opt-in, as in TS, because they write rows (all namespaced and removed
//! afterwards, even when the test panics):
//!
//! ```text
//! ADMIN_DB_TESTS=1 cargo test -p be-admin
//! ```

use std::{
	future::Future,
	sync::{Arc, Mutex},
};

use reloop_service::auth::{AuthAdmin, AuthContext, AuthType};

use sqlx::PgPool;

use crate::{config::Config, state::AppState};

pub struct Fixture {
	pub state: AppState,
	pub tag: String,
	orgs: Mutex<Vec<String>>,
	users: Mutex<Vec<String>>,
	/// `(table, id)` rows outside an organization's cascade.
	rows: Mutex<Vec<(&'static str, String)>>,
}

/// Runs `test` against the local stack when `ADMIN_DB_TESTS=1`, and always
/// removes what it created.
pub async fn with_db<F, Fut>(test: F)
where
	F: FnOnce(Arc<Fixture>) -> Fut,
	Fut: Future<Output = ()> + Send + 'static,
{
	if std::env::var("ADMIN_DB_TESTS").as_deref() != Ok("1") {
		return;
	}
	let state = crate::build_state(Arc::new(Config::from_env())).expect("state builds");
	let fixture = Arc::new(Fixture {
		state,
		tag: format!("admtest_{}", &cuid2::create_id()[..10]),
		orgs: Mutex::default(),
		users: Mutex::default(),
		rows: Mutex::default(),
	});
	let outcome = tokio::spawn(test(fixture.clone())).await;
	fixture.cleanup().await;
	if let Err(error) = outcome {
		std::panic::resume_unwind(error.into_panic());
	}
}

impl Fixture {
	/// An actor id with no user row: the audit insert fails its foreign key.
	pub fn ghost(&self) -> AuthAdmin {
		admin(&format!("{}_ghost", self.tag))
	}

	pub async fn new_user(&self, label: &str, role: &str) -> String {
		let id = format!("{}_{label}", self.tag);
		sqlx::query(
			r#"INSERT INTO "user" (id, name, email, role, created_at, updated_at)
			VALUES ($1, $1, $1 || '@example.test', $2::user_role, now(), now())"#,
		)
		.bind(&id)
		.bind(role)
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

	pub async fn add_member(&self, org: &str, user: &str, role: &str) {
		sqlx::query(
			"INSERT INTO member (id, organization_id, user_id, role, created_at) VALUES ($1, $2, $3, $4, now())",
		)
		.bind(format!("{org}_{user}"))
		.bind(org)
		.bind(user)
		.bind(role)
		.execute(&self.state.db)
		.await
		.expect("insert member");
	}

	/// Remembers a row that no tracked organization or user cascades to
	/// (a sending IP, a startup application) for cleanup, along with the
	/// audit rows about it.
	pub fn track(&self, table: &'static str, id: &str) {
		self.rows.lock().unwrap().push((table, id.to_string()));
	}

	/// Audit actions recorded for `resource_id`, oldest first.
	pub async fn audit_actions(&self, resource_id: &str) -> Vec<String> {
		sqlx::query_scalar(
			"SELECT action FROM admin_audit_log WHERE resource_id = $1 ORDER BY created_at, id",
		)
		.bind(resource_id)
		.fetch_all(&self.state.db)
		.await
		.expect("read audit rows")
	}

	async fn cleanup(&self) {
		let db = &self.state.db;
		let orgs = self.orgs.lock().unwrap().clone();
		let users = self.users.lock().unwrap().clone();
		let rows = self.rows.lock().unwrap().clone();
		// Organizations cascade their contacts, members, domains and IP
		// assignments; users cascade the audit rows they wrote.
		let _ = sqlx::query("DELETE FROM organization WHERE id = ANY($1)")
			.bind(&orgs)
			.execute(db)
			.await;
		for (table, id) in &rows {
			let _ = sqlx::query("DELETE FROM admin_audit_log WHERE resource_id = $1")
				.bind(id)
				.execute(db)
				.await;
			let _ = sqlx::query(&format!("DELETE FROM {table} WHERE id = $1"))
				.bind(id)
				.execute(db)
				.await;
		}
		let _ = sqlx::query(r#"DELETE FROM "user" WHERE id = ANY($1)"#)
			.bind(&users)
			.execute(db)
			.await;
	}
}

/// [`with_db`] with an organization and a platform admin already created:
/// `test(pool, organization_id, admin_user_id)`.
pub async fn with_org<F, Fut>(test: F)
where
	F: FnOnce(PgPool, String, String) -> Fut + Send + 'static,
	Fut: Future<Output = ()> + Send + 'static,
{
	with_db(|fx| async move {
		let org = fx.new_org("org").await;
		let admin = fx.new_user("admin", "super-admin").await;
		test(fx.state.db.clone(), org, admin).await;
	})
	.await;
}

/// A platform-admin session for `user_id`.
pub fn admin(user_id: &str) -> AuthAdmin {
	AuthAdmin(AuthContext {
		user_id: user_id.to_string(),
		organization_id: None,
		platform_role: Some("super-admin".into()),
		auth_type: AuthType::Session,
		api_key_id: None,
	})
}
