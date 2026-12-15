//! Suppression removal is scoped to one organization
//! (`test/admin-db.test.ts`). Opt-in: `ADMIN_DB_TESTS=1`.

use axum::extract::{Path, State};

use super::{models::ReasonFilter, *};
use crate::test_db::{admin, with_db};

async fn insert_contact(
	state: &AppState,
	email: &str,
	org: &str,
	user: &str,
	status: &str,
	reason: Option<&str>,
) -> String {
	sqlx::query_scalar(
		r#"INSERT INTO contact (id, email, organization_id, user_id, status, suppression_reason, suppressed_at, created_at, updated_at)
		VALUES ('con_' || $6, $1, $2, $3, $4::contact_status, $5::suppression_reason, CASE WHEN $5 IS NULL THEN NULL ELSE now() END, now(), now())
		RETURNING id"#,
	)
	.bind(email)
	.bind(org)
	.bind(user)
	.bind(status)
	.bind(reason)
	.bind(cuid2::create_id())
	.fetch_one(&state.db)
	.await
	.expect("insert contact")
}

#[derive(sqlx::FromRow)]
struct Row {
	status: String,
	suppression_reason: Option<String>,
	unsuppressed_at: Option<chrono::NaiveDateTime>,
}

async fn row(state: &AppState, id: &str) -> Row {
	sqlx::query_as(
		"SELECT status::text AS status, suppression_reason::text AS suppression_reason, unsuppressed_at FROM contact WHERE id = $1",
	)
	.bind(id)
	.fetch_one(&state.db)
	.await
	.unwrap()
}

#[test]
fn reason_filter_parses_from_the_query() {
	let q: ListQuery = crate::extract::parse_query("reason=hard_bounce&q=a").unwrap();
	assert_eq!(q.reason, Some(ReasonFilter::HardBounce));
	assert!(crate::extract::parse_query::<ListQuery>("reason=other").is_err());
}

#[tokio::test]
async fn clears_the_selected_org_only_and_records_the_override() {
	with_db(|fx| async move {
		let owner = fx.new_user("supp_owner", "user").await;
		let admin_id = fx.new_user("supp_admin", "super-admin").await;
		let org_a = fx.new_org("supp_a").await;
		let org_b = fx.new_org("supp_b").await;
		let email = format!("{}-bounced@example.test", fx.tag);
		let a = insert_contact(
			&fx.state,
			&email,
			&org_a,
			&owner,
			"blocked",
			Some("hard_bounce"),
		)
		.await;
		let b = insert_contact(
			&fx.state,
			&email.to_uppercase(),
			&org_b,
			&owner,
			"unsubscribed",
			Some("spam_complaint"),
		)
		.await;

		let result = remove_suppression(State(fx.state.clone()), admin(&admin_id), Path(a.clone()))
			.await
			.unwrap();
		assert_eq!(result.0.cleared, 1);

		let after_a = row(&fx.state, &a).await;
		assert_eq!(after_a.status, "subscribed");
		assert_eq!(after_a.suppression_reason, None);
		assert!(after_a.unsuppressed_at.is_some());

		// The other org's complaint is its own compliance record: untouched.
		let after_b = row(&fx.state, &b).await;
		assert_eq!(after_b.status, "unsubscribed");
		assert_eq!(
			after_b.suppression_reason.as_deref(),
			Some("spam_complaint")
		);

		assert_eq!(fx.audit_actions(&a).await, vec!["suppression.removed"]);

		// The list finds suppressed rows with an escaped search.
		let listed = list_suppressions(
			State(fx.state.clone()),
			admin(&admin_id),
			QueryParams(ListQuery {
				limit: None,
				offset: None,
				q: Some(email.clone()),
				reason: Some(ReasonFilter::SpamComplaint),
			}),
		)
		.await
		.unwrap();
		assert_eq!(listed.0.total, 1);
		assert_eq!(listed.0.items[0].id, b);
	})
	.await;
}

#[tokio::test]
async fn keeps_a_persons_own_unsubscribe_when_clearing_a_bounce() {
	with_db(|fx| async move {
		let owner = fx.new_user("supp_owner2", "user").await;
		let admin_id = fx.new_user("supp_admin2", "super-admin").await;
		let org = fx.new_org("supp_c").await;
		let id = insert_contact(
			&fx.state,
			&format!("{}-unsub@example.test", fx.tag),
			&org,
			&owner,
			"unsubscribed",
			Some("mailbox_full"),
		)
		.await;
		let _ = remove_suppression(State(fx.state.clone()), admin(&admin_id), Path(id.clone()))
			.await
			.unwrap();
		let after = row(&fx.state, &id).await;
		assert_eq!(after.status, "unsubscribed");
		assert_eq!(after.suppression_reason, None);
	})
	.await;
}

#[tokio::test]
async fn rolls_back_when_the_audit_row_cannot_be_written() {
	with_db(|fx| async move {
		let owner = fx.new_user("supp_owner3", "user").await;
		let org = fx.new_org("supp_d").await;
		let id = insert_contact(
			&fx.state,
			&format!("{}-rollback@example.test", fx.tag),
			&org,
			&owner,
			"blocked",
			Some("hard_bounce"),
		)
		.await;
		assert!(
			remove_suppression(State(fx.state.clone()), fx.ghost(), Path(id.clone()))
				.await
				.is_err()
		);
		let after = row(&fx.state, &id).await;
		assert_eq!(after.status, "blocked");
		assert_eq!(after.suppression_reason.as_deref(), Some("hard_bounce"));
	})
	.await;
}

#[tokio::test]
async fn unknown_contacts_are_404() {
	with_db(|fx| async move {
		let admin_id = fx.new_user("supp_admin4", "super-admin").await;
		let error = remove_suppression(
			State(fx.state.clone()),
			admin(&admin_id),
			Path(format!("{}_missing", fx.tag)),
		)
		.await
		.unwrap_err();
		assert_eq!(error.status, 404);
		assert_eq!(error.body.message, "Contact not found");
	})
	.await;
}
