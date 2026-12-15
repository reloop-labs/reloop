use axum::extract::{Path, State};

use super::*;
use crate::test_db::{admin, with_db};

#[test]
fn reasons_are_bounded() {
	assert!(validate_reason("spam").is_ok());
	assert_eq!(validate_reason("").unwrap_err().status, 422);
	assert!(validate_reason(&"x".repeat(500)).is_ok());
	assert!(validate_reason(&"x".repeat(501)).is_err());
}

/// `test/admin-db.test.ts`: "spam block with banUsers".
#[tokio::test]
async fn never_bans_platform_admins_or_the_acting_admin() {
	with_db(|fx| async move {
		let actor = fx.new_user("spam_actor", "super-admin").await;
		let other_admin = fx.new_user("spam_other_admin", "super-admin").await;
		let spammer = fx.new_user("spam_member", "user").await;
		let org = fx.new_org("spam").await;
		for user in [&actor, &other_admin, &spammer] {
			fx.add_member(&org, user, "member").await;
		}

		let result = block_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(SpamBlockBody {
				reason: "test".into(),
				ban_users: Some(true),
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(result.banned_user_count, 1);
		assert_eq!(result.status, "suspended");

		let banned: Vec<(String, Option<bool>)> =
			sqlx::query_as(r#"SELECT id, banned FROM "user" WHERE id = ANY($1)"#)
				.bind([&actor, &other_admin, &spammer])
				.fetch_all(&fx.state.db)
				.await
				.unwrap();
		let is_banned = |id: &str| {
			banned
				.iter()
				.find(|(u, _)| u == id)
				.and_then(|(_, b)| *b)
				.unwrap_or(false)
		};
		assert!(is_banned(&spammer));
		assert!(!is_banned(&actor));
		assert!(!is_banned(&other_admin));

		let status: String =
			sqlx::query_scalar("SELECT status::text FROM organization WHERE id = $1")
				.bind(&org)
				.fetch_one(&fx.state.db)
				.await
				.unwrap();
		assert_eq!(status, "suspended");

		let unblocked = unblock_organization(
			State(fx.state.clone()),
			admin(&actor),
			Path(org.clone()),
			JsonBody(SpamUnblockBody {
				reason: "appeal".into(),
				unban_users: Some(true),
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(unblocked.unbanned_user_count, 3);
		assert_eq!(
			fx.audit_actions(&org).await,
			vec!["organization.spam.blocked", "organization.spam.unblocked"]
		);

		let report = get_spam_report(State(fx.state.clone()), admin(&actor), Path(org.clone()))
			.await
			.unwrap()
			.0;
		assert_eq!(report.organization_id, org);
		assert!(report.signals.iter().any(|s| s.id == "org_age_lt_24h"));
	})
	.await;
}

#[tokio::test]
async fn a_block_rolls_back_when_the_audit_row_cannot_be_written() {
	with_db(|fx| async move {
		let org = fx.new_org("spam_rollback").await;
		assert!(
			block_organization(
				State(fx.state.clone()),
				fx.ghost(),
				Path(org.clone()),
				JsonBody(SpamBlockBody {
					reason: "test".into(),
					ban_users: None,
				}),
			)
			.await
			.is_err()
		);
		let status: String =
			sqlx::query_scalar("SELECT status::text FROM organization WHERE id = $1")
				.bind(&org)
				.fetch_one(&fx.state.db)
				.await
				.unwrap();
		assert_eq!(status, "active");
	})
	.await;
}
