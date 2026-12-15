use axum::extract::{Path, State};

use super::*;
use crate::test_db::{admin, with_db};

/// Reading received mail writes an audit row, and fails closed
/// (the inbound twin of the TS email-detail test).
#[tokio::test]
async fn detail_is_audited_and_fails_closed() {
	with_db(|fx| async move {
		let owner = fx.new_user("in_owner", "user").await;
		let admin_id = fx.new_user("in_admin", "super-admin").await;
		let org = fx.new_org("in").await;
		let suffix = cuid2::create_id();
		let domain_id: String = sqlx::query_scalar(
			r#"INSERT INTO domain (id, domain, organization_id, user_id, created_at, updated_at)
			VALUES ('dom_' || $3, $3 || '.example.test', $1, $2, now(), now()) RETURNING id"#,
		)
		.bind(&org)
		.bind(&owner)
		.bind(&suffix)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();
		let mailbox_id: String = sqlx::query_scalar(
			r#"INSERT INTO mailbox (id, email, organization_id, domain_id, created_at, updated_at)
			VALUES ('mbx_' || $3, 'in@' || $3 || '.example.test', $1, $2, now(), now()) RETURNING id"#,
		)
		.bind(&org)
		.bind(&domain_id)
		.bind(&suffix)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();
		let email_id: String = sqlx::query_scalar(
			r#"INSERT INTO inbound_email (id, mailbox_id, organization_id, from_email, to_emails, subject, spam_score, created_at)
			VALUES ('ie_' || $3, $1, $2, 'sender@example.test', ARRAY['in@example.test'], 'private', 0.1, now()) RETURNING id"#,
		)
		.bind(&mailbox_id)
		.bind(&org)
		.bind(&suffix)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();

		let detail = get_inbound(State(fx.state.clone()), admin(&admin_id), Path(email_id.clone()))
			.await
			.unwrap()
			.0;
		assert_eq!(detail.id, email_id);
		assert_eq!(detail.subject, "private");
		assert_eq!(
			serde_json::to_value(&detail).unwrap()["spamScore"],
			serde_json::json!(0.1)
		);
		assert_eq!(
			fx.audit_actions(&email_id).await,
			vec!["inbound_email.content_viewed"]
		);

		assert!(
			get_inbound(State(fx.state.clone()), fx.ghost(), Path(email_id.clone()))
				.await
				.is_err()
		);

		let listed = list_inbound(
			State(fx.state.clone()),
			admin(&admin_id),
			QueryParams(ListQuery {
				limit: None,
				offset: None,
				q: Some("sender@example".into()),
				status: Some("bogus".into()),
				organization_id: Some(org.clone()),
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(listed.total, 1);
		assert_eq!(listed.items[0].mailbox_email.as_deref(), Some(format!("in@{suffix}.example.test").as_str()));
	})
	.await;
}

#[tokio::test]
async fn long_searches_are_refused() {
	with_db(|fx| async move {
		let admin_id = fx.new_user("in_admin2", "super-admin").await;
		let error = list_inbound(
			State(fx.state.clone()),
			admin(&admin_id),
			QueryParams(ListQuery {
				limit: None,
				offset: None,
				q: Some("x".repeat(201)),
				status: None,
				organization_id: None,
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 422);
	})
	.await;
}
