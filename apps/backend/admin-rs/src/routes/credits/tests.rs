//! Credit top-ups against a real Postgres (TS `test/admin-db.test.ts`).
//! Opt-in: `ADMIN_DB_TESTS=1 cargo test -p be-admin`.

use super::topup::topup;
use crate::test_db::with_org;

#[tokio::test]
async fn ledger_balance_after_is_exact_under_concurrent_topups() {
	with_org(|pool, org, admin| async move {
		topup(&pool, &admin, &org, 1, None).await.unwrap();
		let racing = (0..5).map(|_| topup(&pool, &admin, &org, 10, None));
		for result in futures_util::future::join_all(racing).await {
			result.unwrap();
		}
		let mut balances: Vec<i32> = sqlx::query_scalar(
			"SELECT balance_after FROM credit_ledger
			WHERE organization_id = $1 AND entry_type = 'manual_adjustment'",
		)
		.bind(&org)
		.fetch_all(&pool)
		.await
		.unwrap();
		balances.sort_unstable();
		let first = balances[0];
		assert_eq!(balances, [0, 10, 20, 30, 40, 50].map(|d| first + d));
	})
	.await;
}

#[tokio::test]
async fn unknown_organization_is_404() {
	with_org(|pool, org, admin| async move {
		let error = topup(&pool, &admin, &format!("{org}_missing"), 5, None)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 404);
	})
	.await;
}
