//! SQL, by area: `billing.rs` (billing routes, Polar webhooks and
//! customers) and `credits.rs` (credits routes, usage, subscribers).
//! Provisioning, credit-pack grants and refunds are in `org_billing.rs`;
//! plan changes, period close, refills and ledger inserts in
//! `reloop_service::org_plan`.

pub mod billing;
pub mod credits;

use sqlx::PgConnection;

/// Checked before provisioning billing rows for an id taken from a request
/// or a webhook: the rows' foreign key would otherwise fail as a 500.
pub async fn organization_exists(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM organization WHERE id = $1)")
		.bind(organization_id)
		.fetch_one(conn)
		.await
}
