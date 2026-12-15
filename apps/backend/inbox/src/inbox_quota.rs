//! `lib/inbox-quota.ts`: the plan's agent-inbox cap (`organization_plan.
//! max_agent_inboxes`, default 1), checked under a transaction-scoped advisory
//! lock (`pg_advisory_xact_lock(hashtext('<org>:inbox'))`) in the same
//! transaction as the insert or re-activation. Self-hosted
//! (`reloop_service::billing::is_self_hosted`) never blocks.
//!
//! The database steps sit behind the small [`QuotaTx`] trait so the TS tests
//! that used a fake transaction (`test/inbox-quota.test.ts`) run without
//! Postgres; `test/inbox-billing-audit.test.ts` is ported as opt-in database
//! tests (`INBOX_DB_TESTS=1`).

use reloop_service::{ApiError, ApiResult, billing::is_self_hosted};
use sqlx::PgConnection;

use crate::errors;

/// `DEFAULT_MAX_AGENT_INBOXES`: used when the organization has no plan row.
pub const DEFAULT_MAX_AGENT_INBOXES: i64 = 1;

/// `InboxSlotDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxSlotDecision {
	Ok,
	Full { used: i64, limit: i64 },
}

/// `decideInboxSlot`: whether one more agent inbox fits the plan cap. Pure:
/// callers persist the new row under the same transaction as the count.
pub fn decide_inbox_slot(used: i64, limit: i64) -> InboxSlotDecision {
	if used >= limit {
		return InboxSlotDecision::Full { used, limit };
	}
	InboxSlotDecision::Ok
}

/// Which mailboxes count against the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counted<'a> {
	/// Every mailbox of the organization (`assertInboxQuota`).
	All,
	/// Active mailboxes other than this one (`assertCanActivateInbox`).
	ActiveExcept(&'a str),
}

/// The three database steps of a quota check, on the caller's transaction.
trait QuotaTx: Send {
	/// `select pg_advisory_xact_lock(hashtext('<org>:inbox'))`.
	async fn lock_org(&mut self, organization_id: &str) -> sqlx::Result<()>;
	/// `organization_plan.max_agent_inboxes`, `None` without a plan row.
	async fn max_agent_inboxes(&mut self, organization_id: &str) -> sqlx::Result<Option<i64>>;
	async fn count_mailboxes(
		&mut self,
		organization_id: &str,
		counted: Counted<'_>,
	) -> sqlx::Result<i64>;
}

impl QuotaTx for PgConnection {
	async fn lock_org(&mut self, organization_id: &str) -> sqlx::Result<()> {
		sqlx::query("select pg_advisory_xact_lock(hashtext($1))")
			.bind(format!("{organization_id}:inbox"))
			.execute(&mut *self)
			.await
			.map(|_| ())
	}

	async fn max_agent_inboxes(&mut self, organization_id: &str) -> sqlx::Result<Option<i64>> {
		let limit: Option<i32> = sqlx::query_scalar(
			"SELECT max_agent_inboxes FROM organization_plan WHERE organization_id = $1 LIMIT 1",
		)
		.bind(organization_id)
		.fetch_optional(&mut *self)
		.await?;
		Ok(limit.map(i64::from))
	}

	async fn count_mailboxes(
		&mut self,
		organization_id: &str,
		counted: Counted<'_>,
	) -> sqlx::Result<i64> {
		match counted {
			Counted::All => {
				sqlx::query_scalar("SELECT count(*) FROM mailbox WHERE organization_id = $1")
					.bind(organization_id)
					.fetch_one(&mut *self)
					.await
			}
			Counted::ActiveExcept(mailbox_id) => {
				sqlx::query_scalar(
					"SELECT count(*) FROM mailbox \
					 WHERE organization_id = $1 AND status = 'active' AND id <> $2",
				)
				.bind(organization_id)
				.bind(mailbox_id)
				.fetch_one(&mut *self)
				.await
			}
		}
	}
}

/// Lock, read the cap, count, decide: the body both TS functions share.
async fn check<T: QuotaTx>(
	tx: &mut T,
	organization_id: &str,
	counted: Counted<'_>,
	self_hosted: bool,
) -> ApiResult<()> {
	if self_hosted {
		return Ok(());
	}
	tx.lock_org(organization_id)
		.await
		.map_err(ApiError::internal)?;
	let limit = tx
		.max_agent_inboxes(organization_id)
		.await
		.map_err(ApiError::internal)?
		.unwrap_or(DEFAULT_MAX_AGENT_INBOXES);
	let used = tx
		.count_mailboxes(organization_id, counted)
		.await
		.map_err(ApiError::internal)?;
	match decide_inbox_slot(used, limit) {
		InboxSlotDecision::Ok => Ok(()),
		InboxSlotDecision::Full { used, limit } => Err(errors::inbox_limit_reached(used, limit)),
	}
}

async fn check_inbox_quota<T: QuotaTx>(
	tx: &mut T,
	organization_id: &str,
	self_hosted: bool,
) -> ApiResult<()> {
	if organization_id.is_empty() {
		// `throw new Error(...)`: reached apiErrorsPlugin as a 500.
		return Err(ApiError::internal(
			"organizationId is required for inbox quota checks",
		));
	}
	check(tx, organization_id, Counted::All, self_hosted).await
}

/// `assertCanActivateInbox`: lock the org and fail with 402 if turning one
/// more mailbox `active` would exceed the plan cap (e.g. re-enabling an
/// inbox suspended after a downgrade). Must run in the same transaction as
/// the status update.
pub async fn assert_can_activate_inbox(
	conn: &mut PgConnection,
	organization_id: &str,
	mailbox_id: &str,
) -> ApiResult<()> {
	check(
		conn,
		organization_id,
		Counted::ActiveExcept(mailbox_id),
		is_self_hosted(),
	)
	.await
}

/// `assertInboxQuota`: lock the org, count mailboxes, and fail with 402 if
/// the plan is full. Must run in the same transaction as the insert.
pub async fn assert_inbox_quota(conn: &mut PgConnection, organization_id: &str) -> ApiResult<()> {
	check_inbox_quota(conn, organization_id, is_self_hosted()).await
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `test/inbox-quota.test.ts` `decideInboxSlot`.
	#[test]
	fn free_plan_cap_of_1_blocks_the_second_inbox() {
		let (mut used, mut accepted, mut denied) = (0, 0, 0);
		for _ in 0..50 {
			match decide_inbox_slot(used, 1) {
				InboxSlotDecision::Ok => {
					used += 1;
					accepted += 1;
				}
				InboxSlotDecision::Full { .. } => denied += 1,
			}
		}
		assert_eq!((accepted, denied, used), (1, 49, 1));
	}

	#[test]
	fn a_paid_cap_of_5_allows_five_inboxes_then_blocks() {
		let (mut used, mut accepted) = (0, 0);
		for _ in 0..20 {
			if decide_inbox_slot(used, 5) == InboxSlotDecision::Ok {
				used += 1;
				accepted += 1;
			}
		}
		assert_eq!((accepted, used), (5, 5));
	}

	/// `test/inbox-quota.test.ts` `fakeTx`.
	struct FakeTx {
		max_agent_inboxes: i64,
		used: i64,
		plan_reads: usize,
	}

	impl FakeTx {
		fn new(max_agent_inboxes: i64, used: i64) -> Self {
			Self {
				max_agent_inboxes,
				used,
				plan_reads: 0,
			}
		}
	}

	impl QuotaTx for FakeTx {
		async fn lock_org(&mut self, _: &str) -> sqlx::Result<()> {
			Ok(())
		}

		async fn max_agent_inboxes(&mut self, _: &str) -> sqlx::Result<Option<i64>> {
			self.plan_reads += 1;
			Ok(Some(self.max_agent_inboxes))
		}

		async fn count_mailboxes(&mut self, _: &str, _: Counted<'_>) -> sqlx::Result<i64> {
			Ok(self.used)
		}
	}

	#[tokio::test]
	async fn cloud_enforces_the_plan_cap() {
		let mut full = FakeTx::new(1, 1);
		let error = check_inbox_quota(&mut full, "org_1", false)
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 402);
		assert_eq!(full.plan_reads, 1);

		let mut room = FakeTx::new(5, 4);
		assert!(check_inbox_quota(&mut room, "org_1", false).await.is_ok());
	}

	#[tokio::test]
	async fn self_hosted_never_reads_the_plan_or_blocks() {
		let mut full = FakeTx::new(1, 50);
		assert!(check_inbox_quota(&mut full, "org_1", true).await.is_ok());
		assert_eq!(full.plan_reads, 0);
	}

	#[tokio::test]
	async fn an_empty_organization_is_a_500() {
		let mut tx = FakeTx::new(5, 0);
		let error = check_inbox_quota(&mut tx, "", false).await.unwrap_err();
		assert_eq!(error.status.as_u16(), 500);
		assert_eq!(tx.plan_reads, 0);
	}

	/// `test/inbox-billing-audit.test.ts`: real code against Postgres. Opt-in
	/// (`INBOX_DB_TESTS=1`): it writes rows, and removes them afterwards.
	mod billing_audit {
		use std::future::Future;

		use reloop_service::{billing::is_self_hosted, org_plan::sync_inboxes_to_plan_cap};
		use sqlx::PgPool;

		use super::super::*;

		fn enabled() -> bool {
			std::env::var("INBOX_DB_TESTS").as_deref() == Ok("1") && !is_self_hosted()
		}

		async fn pool() -> Option<PgPool> {
			if !enabled() {
				return None;
			}
			dotenvy::dotenv().ok();
			let config = crate::config::Config::from_env();
			let db = reloop_service::db::connect_lazy(&config.pg_url).ok()?;
			reloop_service::db::ping(&db).await.ok()?;
			Some(db)
		}

		struct Org {
			id: String,
			domain_id: String,
		}

		async fn exec(db: &PgPool, sql: &str, binds: &[&str]) {
			let mut query = sqlx::query(sql);
			for bind in binds {
				query = query.bind(*bind);
			}
			query.execute(db).await.unwrap();
		}

		/// `setup(maxAgentInboxes)`, then the test, then cleanup even on panic.
		async fn with_org<F, Fut>(max_agent_inboxes: i32, test: F)
		where
			F: FnOnce(PgPool, String, String) -> Fut + Send + 'static,
			Fut: Future<Output = ()> + Send + 'static,
		{
			let Some(db) = pool().await else {
				eprintln!("skipping: set INBOX_DB_TESTS=1 with a reachable DATABASE_URL");
				return;
			};
			let id = format!("audit_inbox_{}", &cuid2::create_id()[..8]);
			let org = Org {
				domain_id: format!("dom_{id}"),
				id,
			};
			exec(
				&db,
				"INSERT INTO organization (id, name, slug, created_at) VALUES ($1, $1, $1, now())",
				&[&org.id],
			)
			.await;
			exec(
				&db,
				"INSERT INTO \"user\" (id, name, email) VALUES ($1, $1, $1 || '@example.test')",
				&[&org.id],
			)
			.await;
			sqlx::query(
				"INSERT INTO organization_plan (id, organization_id, plan_id, monthly_emails, \
				 daily_email_limit, overage_enabled, max_agent_inboxes, max_webhooks, \
				 max_custom_domains, max_attachment_bytes, data_retention_days, \
				 dedicated_ip_count, max_smtp_providers) \
				 VALUES ('op_' || $1, $1, $2::plan_id, 6000, 200, false, $3, 1, 3, 1048576, 30, 0, 0)",
			)
			.bind(&org.id)
			.bind(if max_agent_inboxes == 1 {
				"free"
			} else {
				"individual"
			})
			.bind(max_agent_inboxes)
			.execute(&db)
			.await
			.unwrap();
			exec(
				&db,
				"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2 || '.test', $2, $2)",
				&[&org.domain_id, &org.id],
			)
			.await;

			let outcome =
				tokio::spawn(test(db.clone(), org.id.clone(), org.domain_id.clone())).await;
			for statement in [
				"DELETE FROM mailbox WHERE organization_id = $1",
				"DELETE FROM domain WHERE organization_id = $1",
				"DELETE FROM organization_plan WHERE organization_id = $1",
				"DELETE FROM organization WHERE id = $1",
				"DELETE FROM \"user\" WHERE id = $1",
			] {
				let _ = sqlx::query(statement).bind(&org.id).execute(&db).await;
			}
			if let Err(error) = outcome {
				std::panic::resume_unwind(error.into_panic());
			}
		}

		/// Same pattern as create-mailbox: quota check + insert in one transaction.
		async fn create_inbox(db: &PgPool, org: &str, domain_id: &str, n: usize) -> ApiResult<()> {
			let mut tx = db.begin().await.map_err(ApiError::internal)?;
			assert_inbox_quota(&mut tx, org).await?;
			sqlx::query(
				"INSERT INTO mailbox (id, email, organization_id, domain_id) VALUES ($1, $2, $3, $4)",
			)
			.bind(format!("mbx_{}", cuid2::create_id()))
			.bind(format!("agent{n}-{}@{org}.test", &cuid2::create_id()[..4]))
			.bind(org)
			.bind(domain_id)
			.execute(&mut *tx)
			.await
			.map_err(ApiError::internal)?;
			tx.commit().await.map_err(ApiError::internal)
		}

		async fn inbox_count(db: &PgPool, org: &str) -> i64 {
			sqlx::query_scalar("SELECT count(*) FROM mailbox WHERE organization_id = $1")
				.bind(org)
				.fetch_one(db)
				.await
				.unwrap()
		}

		/// Plan row + sync in one transaction, as admin convert-plan does.
		async fn downgrade_to(db: &PgPool, org: &str, max_agent_inboxes: i32) {
			let mut tx = db.begin().await.unwrap();
			sqlx::query(
				"UPDATE organization_plan SET max_agent_inboxes = $2 WHERE organization_id = $1",
			)
			.bind(org)
			.bind(max_agent_inboxes)
			.execute(&mut *tx)
			.await
			.unwrap();
			sync_inboxes_to_plan_cap(&mut tx, org, max_agent_inboxes)
				.await
				.unwrap();
			tx.commit().await.unwrap();
		}

		async fn statuses(db: &PgPool, org: &str) -> Vec<String> {
			sqlx::query_scalar(
				"SELECT status::text FROM mailbox WHERE organization_id = $1 \
				 ORDER BY created_at ASC, id ASC",
			)
			.bind(org)
			.fetch_all(db)
			.await
			.unwrap()
		}

		async fn ids_by_age(db: &PgPool, org: &str) -> Vec<(String, String)> {
			sqlx::query_as(
				"SELECT id, status::text FROM mailbox WHERE organization_id = $1 \
				 ORDER BY created_at ASC, id ASC",
			)
			.bind(org)
			.fetch_all(db)
			.await
			.unwrap()
		}

		fn count(statuses: &[String], status: &str) -> usize {
			statuses.iter().filter(|s| *s == status).count()
		}

		#[tokio::test]
		async fn i1_free_plan_first_inbox_allowed_second_blocked() {
			with_org(1, |db, org, domain| async move {
				create_inbox(&db, &org, &domain, 1).await.unwrap();
				assert!(create_inbox(&db, &org, &domain, 2).await.is_err());
				assert_eq!(inbox_count(&db, &org).await, 1);
			})
			.await;
		}

		#[tokio::test]
		async fn i2_pro_plan_five_inboxes_allowed_sixth_blocked() {
			with_org(5, |db, org, domain| async move {
				for i in 0..5 {
					create_inbox(&db, &org, &domain, i).await.unwrap();
				}
				assert!(create_inbox(&db, &org, &domain, 6).await.is_err());
				assert_eq!(inbox_count(&db, &org).await, 5);
			})
			.await;
		}

		#[tokio::test]
		async fn i3_parallel_creation_cannot_exceed_the_cap() {
			with_org(1, |db, org, domain| async move {
				let tasks: Vec<_> = (0..10)
					.map(|i| {
						let (db, org, domain) = (db.clone(), org.clone(), domain.clone());
						tokio::spawn(async move { create_inbox(&db, &org, &domain, i).await })
					})
					.collect();
				for task in tasks {
					let _ = task.await;
				}
				assert_eq!(inbox_count(&db, &org).await, 1);
			})
			.await;
		}

		#[tokio::test]
		async fn i4_downgrade_suspends_inboxes_above_the_cap() {
			with_org(5, |db, org, domain| async move {
				for i in 0..5 {
					create_inbox(&db, &org, &domain, i).await.unwrap();
				}
				downgrade_to(&db, &org, 1).await;
				let s = statuses(&db, &org).await;
				assert_eq!(count(&s, "active"), 1);
				assert_eq!(count(&s, "suspended"), 4);
				assert_eq!(s[0], "active");
			})
			.await;
		}

		#[tokio::test]
		async fn i5_upgrading_again_reactivates_suspended_inboxes() {
			with_org(5, |db, org, domain| async move {
				for i in 0..5 {
					create_inbox(&db, &org, &domain, i).await.unwrap();
				}
				downgrade_to(&db, &org, 1).await;
				downgrade_to(&db, &org, 5).await;
				assert!(statuses(&db, &org).await.iter().all(|s| s == "active"));
			})
			.await;
		}

		#[tokio::test]
		async fn i6_a_suspended_inbox_cannot_be_reenabled_past_the_cap() {
			with_org(5, |db, org, domain| async move {
				for i in 0..5 {
					create_inbox(&db, &org, &domain, i).await.unwrap();
				}
				downgrade_to(&db, &org, 1).await;
				let (suspended, _) = ids_by_age(&db, &org)
					.await
					.into_iter()
					.find(|(_, status)| status == "suspended")
					.expect("expected a suspended inbox");
				let mut tx = db.begin().await.unwrap();
				let error = assert_can_activate_inbox(&mut tx, &org, &suspended)
					.await
					.unwrap_err();
				assert_eq!(error.status.as_u16(), 402);
			})
			.await;
		}

		#[tokio::test]
		async fn i7_user_disabled_inboxes_are_left_alone_and_take_no_slot() {
			with_org(5, |db, org, domain| async move {
				for i in 0..3 {
					create_inbox(&db, &org, &domain, i).await.unwrap();
				}
				let (oldest, _) = ids_by_age(&db, &org).await.remove(0);
				sqlx::query("UPDATE mailbox SET status = 'disabled' WHERE id = $1")
					.bind(&oldest)
					.execute(&db)
					.await
					.unwrap();
				downgrade_to(&db, &org, 1).await;
				let s = statuses(&db, &org).await;
				assert_eq!(s[0], "disabled");
				assert_eq!(count(&s, "active"), 1);
				assert_eq!(count(&s, "suspended"), 1);
			})
			.await;
		}
	}
}
