//! Test helpers: a [`BillingCtx`] over [`FakePolar`] and the local
//! Postgres. Tests that need the database skip (and pass) when it is down.

use sqlx::PgPool;

use crate::polar::{BillingCtx, catalog::CatalogCache, tests::FakePolar};

pub fn ctx<'a>(
	db: &'a PgPool,
	polar: &'a FakePolar,
	catalog: &'a CatalogCache,
) -> BillingCtx<'a, FakePolar> {
	BillingCtx {
		db,
		polar,
		catalog,
		success_url: "https://example.test/ok",
		return_url: "https://example.test/back",
		credits_product_id: "",
	}
}

/// A pool that never connects: for paths that must fail before the
/// database is touched.
pub fn lazy_db() -> PgPool {
	reloop_service::db::connect_lazy("postgresql://nobody@127.0.0.1:1/none").unwrap()
}

/// The local Postgres, or `None` (test skipped) when it is down. The
/// reachability check runs once per test binary.
pub async fn local_db() -> Option<PgPool> {
	static REACHABLE: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
	let url = reloop_service::config::env_or(
		"PG_URL",
		"postgresql://reloop:reloop123@localhost:5432/reloop",
	);
	let reachable = *REACHABLE
		.get_or_init(|| async {
			match reloop_service::db::connect_lazy(&url) {
				Ok(db) => reloop_service::db::ping(&db).await.is_ok(),
				Err(_) => false,
			}
		})
		.await;
	if !reachable {
		eprintln!("skipping: local Postgres not reachable");
		return None;
	}
	reloop_service::db::connect_lazy(&url).ok()
}
