//! A port of `lib/domain-quota.ts` (group `domains`):
//! `decideCustomDomainSlot`, `assertCustomDomainQuota`.

use reloop_service::{ApiError, ApiResult};
use sqlx::PgConnection;

use crate::errors;

/// `DEFAULT_MAX_CUSTOM_DOMAINS`.
pub const DEFAULT_MAX_CUSTOM_DOMAINS: i64 = 3;

/// `DomainSlotDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DomainSlotDecision {
	Ok,
	Full { used: i64, limit: i64 },
}

/// `decideCustomDomainSlot({ used, limit })`: whether one more custom
/// domain fits the plan cap. Pure: callers persist the new row under the
/// same transaction as the count.
pub fn decide_custom_domain_slot(used: i64, limit: i64) -> DomainSlotDecision {
	if used >= limit {
		return DomainSlotDecision::Full { used, limit };
	}
	DomainSlotDecision::Ok
}

/// `assertCustomDomainQuota(organizationId, tx)`: lock the org, count
/// non-deleted sending domains, and fail with 402 if the plan is full. Must
/// run in the same transaction as the insert / undelete (pass `&mut *tx`).
/// Tracking verification (`is_tracking_domain`) does not affect the count.
pub async fn assert_custom_domain_quota(
	conn: &mut PgConnection,
	organization_id: &str,
) -> ApiResult<()> {
	assert_custom_domain_quota_with(
		conn,
		organization_id,
		reloop_service::billing::is_self_hosted(),
	)
	.await
}

/// [`assert_custom_domain_quota`] with `isSelfHosted()` passed in (tests).
pub async fn assert_custom_domain_quota_with(
	conn: &mut PgConnection,
	organization_id: &str,
	self_hosted: bool,
) -> ApiResult<()> {
	if organization_id.is_empty() {
		return Err(ApiError::internal(
			"organizationId is required for domain quota checks",
		));
	}
	if self_hosted {
		return Ok(());
	}

	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
		.bind(organization_id)
		.execute(&mut *conn)
		.await
		.map_err(ApiError::internal)?;

	let plan_limit: Option<i32> = sqlx::query_scalar(
		"SELECT max_custom_domains FROM organization_plan WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	let limit = plan_limit.map_or(DEFAULT_MAX_CUSTOM_DOMAINS, i64::from);

	// Count every non-deleted sending domain. `is_tracking_domain` only
	// means the tracking CNAME verified; it must not drop the domain out of
	// the cap. Bring-your-own SMTP domains are covered by the provider cap.
	let used: i64 = sqlx::query_scalar(
		"SELECT count(*) FROM domain WHERE organization_id = $1 AND deleted_at IS NULL \
		 AND is_sending_email_enabled = true AND smtp_provider_id IS NULL",
	)
	.bind(organization_id)
	.fetch_one(&mut *conn)
	.await
	.map_err(ApiError::internal)?;

	match decide_custom_domain_slot(used, limit) {
		DomainSlotDecision::Ok => Ok(()),
		DomainSlotDecision::Full { used, limit } => {
			Err(errors::domain::domain_limit_reached(used, limit))
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::test_support::with_db;

	/// `domain-quota.test.ts`: free plan cap of 3 blocks the fourth domain.
	#[test]
	fn free_plan_cap_of_3_blocks_the_fourth_domain() {
		let (mut used, mut accepted, mut denied) = (0, 0, 0);
		for _ in 0..50 {
			match decide_custom_domain_slot(used, 3) {
				DomainSlotDecision::Ok => {
					used += 1;
					accepted += 1;
				}
				DomainSlotDecision::Full { .. } => denied += 1,
			}
		}
		assert_eq!((accepted, denied, used), (3, 47, 3));
	}

	/// `domain-quota.test.ts`: a paid cap of 5 allows five domains then blocks.
	#[test]
	fn a_paid_cap_of_5_allows_five_domains_then_blocks() {
		let (mut used, mut accepted) = (0, 0);
		for _ in 0..20 {
			if decide_custom_domain_slot(used, 5) == DomainSlotDecision::Ok {
				used += 1;
				accepted += 1;
			}
		}
		assert_eq!((accepted, used), (5, 5));
	}

	/// `domain-quota.test.ts`: `DomainErrors.domainLimitReached`.
	#[test]
	fn domain_limit_reached_is_402_with_used_vs_plan_cap() {
		let err = errors::domain::domain_limit_reached(1, 1);
		assert_eq!(err.status, 402);
		assert_eq!(err.body.message, "Domain limit reached");
		let why = err.body.why.as_deref().unwrap();
		assert!(why.contains("1 custom domain"), "{why}");
		assert!(why.contains("already have 1"), "{why}");
		assert!(err.body.fix.as_deref().unwrap().contains("upgrade"));
	}

	/// `domain-quota.test.ts`: `KumoMtaErrors.abuseBlocked`.
	#[test]
	fn abuse_blocked_is_403_with_the_matched_signals() {
		let err = errors::kumomta::abuse_blocked(&["sms_gateway".to_string()]);
		assert_eq!(err.status, 403);
		assert_eq!(err.body.message, "Message rejected");
		assert!(err.body.why.as_deref().unwrap().contains("sms_gateway"));
	}

	async fn insert_domains(fx: &crate::test_support::Fixture, org: &str, user: &str, n: usize) {
		for i in 0..n {
			sqlx::query(
				"INSERT INTO domain (id, domain, organization_id, user_id, created_at, updated_at) \
				 VALUES ($1, $2, $3, $4, now(), now())",
			)
			.bind(crate::shared::rows::new_domain_id())
			.bind(format!("q{i}.{}.example.com", fx.tag))
			.bind(org)
			.bind(user)
			.execute(&fx.state.db)
			.await
			.unwrap();
		}
	}

	/// `domain-quota.test.ts`: Cloud enforces the plan cap.
	#[tokio::test]
	async fn cloud_enforces_the_plan_cap() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("full").await;
			sqlx::query(
				"INSERT INTO organization_plan (id, organization_id, max_custom_domains) VALUES ($1, $1, 3)",
			)
			.bind(&org)
			.execute(&fx.state.db)
			.await
			.unwrap();
			insert_domains(&fx, &org, &user, 3).await;
			let mut tx = fx.state.db.begin().await.unwrap();
			let err = assert_custom_domain_quota_with(&mut tx, &org, false)
				.await
				.unwrap_err();
			assert_eq!(err.status, 402);
			drop(tx);

			let (room, room_user) = fx.new_org_with_owner("room").await;
			sqlx::query(
				"INSERT INTO organization_plan (id, organization_id, max_custom_domains) VALUES ($1, $1, 5)",
			)
			.bind(&room)
			.execute(&fx.state.db)
			.await
			.unwrap();
			insert_domains(&fx, &room, &room_user, 4).await;
			let mut tx = fx.state.db.begin().await.unwrap();
			assert!(
				assert_custom_domain_quota_with(&mut tx, &room, false)
					.await
					.is_ok()
			);

			// No plan row: the default cap of 3.
			let (none, none_user) = fx.new_org_with_owner("none").await;
			insert_domains(&fx, &none, &none_user, 3).await;
			let mut tx = fx.state.db.begin().await.unwrap();
			let err = assert_custom_domain_quota_with(&mut tx, &none, false)
				.await
				.unwrap_err();
			assert_eq!(err.status, 402);
		})
		.await;
	}

	/// `domain-quota.test.ts`: self-hosted never reads the plan or blocks.
	#[tokio::test]
	async fn self_hosted_never_blocks() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("sh").await;
			insert_domains(&fx, &org, &user, 5).await;
			let mut tx = fx.state.db.begin().await.unwrap();
			assert!(
				assert_custom_domain_quota_with(&mut tx, &org, true)
					.await
					.is_ok()
			);
		})
		.await;
	}
}
