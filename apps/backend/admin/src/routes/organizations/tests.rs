//! Admin organization actions against a real Postgres (TS
//! `test/admin-db.test.ts`): audit atomicity and plan conversions.
//!
//! Opt-in because they write rows (namespaced and removed afterwards, even
//! on panic): `ADMIN_DB_TESTS=1 cargo test -p be-admin`.

use super::{
	convert_plan::convert_organization_plan,
	downgrade_plan::downgrade_organization_plan,
	models::{ConvertPlanBody, ConvertTarget, OrganizationStatus},
	status::set_organization_status,
};
use reloop_service::pricing::PlanId;

use crate::test_db::with_org;

#[tokio::test]
async fn status_change_rolls_back_if_the_audit_fails() {
	with_org(|pool, org, _admin| async move {
		// An actor with no user row: the audit insert fails its foreign key.
		let ghost = format!("{org}_ghost");
		let result =
			set_organization_status(&pool, &ghost, &org, OrganizationStatus::Suspended, None).await;
		assert!(result.is_err());
		let status: String =
			sqlx::query_scalar("SELECT status::text FROM organization WHERE id = $1")
				.bind(&org)
				.fetch_one(&pool)
				.await
				.unwrap();
		assert_eq!(status, "active");
	})
	.await;
}

#[tokio::test]
async fn status_change_is_audited_with_the_previous_status() {
	with_org(|pool, org, admin| async move {
		set_organization_status(
			&pool,
			&admin,
			&org,
			OrganizationStatus::Suspended,
			Some("spam".into()),
		)
		.await
		.unwrap();
		let (action, metadata): (String, serde_json::Value) =
			sqlx::query_as("SELECT action, metadata FROM admin_audit_log WHERE resource_id = $1")
				.bind(&org)
				.fetch_one(&pool)
				.await
				.unwrap();
		assert_eq!(action, "organization.suspended");
		assert_eq!(metadata["previousStatus"], "active");
		assert_eq!(metadata["reason"], "spam");
	})
	.await;
}

#[tokio::test]
async fn convert_then_downgrade() {
	with_org(|pool, org, admin| async move {
		let body = ConvertPlanBody {
			target_plan_id: Some(ConvertTarget::Startup),
			..ConvertPlanBody::default()
		};
		let converted = convert_organization_plan(&pool, &admin, &org, body)
			.await
			.unwrap();
		assert_eq!(
			(converted.previous_plan_id, converted.plan_id),
			(PlanId::Free, PlanId::Startup)
		);
		assert_eq!(converted.monthly_emails, 100_000);

		// Converting again (or lower) is refused.
		let again = convert_organization_plan(&pool, &admin, &org, ConvertPlanBody::default())
			.await
			.unwrap_err();
		assert_eq!(again.body.message, "Already on a higher plan");

		let downgraded = downgrade_organization_plan(&pool, &admin, &org, None)
			.await
			.unwrap();
		assert_eq!(downgraded.previous_plan_id, "startup");
		assert_eq!(downgraded.plan_id, PlanId::Free);
		let (plan, remaining): (String, i32) = sqlx::query_as(
			"SELECT p.plan_id::text, c.credits_remaining FROM organization_plan p
			JOIN organization_credits c ON c.organization_id = p.organization_id
			WHERE p.organization_id = $1",
		)
		.bind(&org)
		.fetch_one(&pool)
		.await
		.unwrap();
		assert_eq!((plan.as_str(), remaining), ("free", 6_000));
		let periods: i64 =
			sqlx::query_scalar("SELECT count(*) FROM billing_period WHERE organization_id = $1")
				.bind(&org)
				.fetch_one(&pool)
				.await
				.unwrap();
		assert_eq!(periods, 1);

		let free = downgrade_organization_plan(&pool, &admin, &org, None)
			.await
			.unwrap_err();
		assert_eq!(free.body.message, "Already on Free");
	})
	.await;
}

#[tokio::test]
async fn reactivating_ends_an_abuse_restriction_and_suspending_keeps_it() {
	with_org(|pool, org, admin| async move {
		sqlx::query(
			r#"UPDATE organization SET status = 'suspended', restricted_at = now(),
				restricted_by = 'auto', restriction_reason = 'r', restriction_message = 'm'
			WHERE id = $1"#,
		)
		.bind(&org)
		.execute(&pool)
		.await
		.unwrap();
		let restricted = |pool: sqlx::PgPool, org: String| async move {
			sqlx::query_scalar::<_, bool>(
				"SELECT restricted_at IS NOT NULL AND restriction_message IS NOT NULL FROM organization WHERE id = $1",
			)
			.bind(&org)
			.fetch_one(&pool)
			.await
			.unwrap()
		};

		set_organization_status(&pool, &admin, &org, OrganizationStatus::Suspended, None)
			.await
			.unwrap();
		assert!(restricted(pool.clone(), org.clone()).await);

		assert!(
			set_organization_status(&pool, &admin, &org, OrganizationStatus::Active, None)
				.await
				.unwrap()
		);
		assert!(!restricted(pool.clone(), org.clone()).await);
	})
	.await;
}
