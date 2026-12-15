use axum::extract::{Path, State};

use super::*;
use crate::test_db::{admin, with_db};

#[test]
fn caps_are_validated_like_ts() {
	assert_eq!(parse_cap(None).unwrap(), None);
	assert_eq!(parse_cap(Some(1.0)).unwrap(), Some(1));
	assert_eq!(parse_cap(Some(1_000_000.0)).unwrap(), Some(1_000_000));
	assert_eq!(parse_cap(Some(0.0)).unwrap_err().status, 422);
	assert_eq!(parse_cap(Some(1_000_001.0)).unwrap_err().status, 422);
	let fractional = parse_cap(Some(1.5)).unwrap_err();
	assert_eq!(fractional.status, 400);
	assert_eq!(fractional.body.message, "Invalid daily cap override");
	assert_eq!(fractional.body.why.as_deref(), Some("Got 1.5"));
}

#[test]
fn metadata_drops_absent_fields() {
	assert_eq!(
		metadata(vec![("a", Some(json!(1))), ("reason", None)]),
		json!({ "a": 1 })
	);
}

async fn insert_domain(fx: &crate::test_db::Fixture, org: &str, user: &str) -> String {
	sqlx::query_scalar(
		r#"INSERT INTO domain (id, domain, organization_id, user_id, created_at, updated_at)
		VALUES ('dom_' || $3, $3 || '.example.test', $1, $2, now(), now())
		RETURNING id"#,
	)
	.bind(org)
	.bind(user)
	.bind(format!("{}_{}", fx.tag, cuid2::create_id()))
	.fetch_one(&fx.state.db)
	.await
	.expect("insert domain")
}

#[tokio::test]
async fn block_status_and_cap_changes_are_audited() {
	with_db(|fx| async move {
		let owner = fx.new_user("dom_owner", "user").await;
		let admin_id = fx.new_user("dom_admin", "super-admin").await;
		let org = fx.new_org("dom").await;
		let domain_id = insert_domain(&fx, &org, &owner).await;
		let state = || State(fx.state.clone());

		let blank = block_domain(
			state(),
			admin(&admin_id),
			Path(domain_id.clone()),
			JsonBody(BlockDomainBody {
				message: "   ".into(),
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(blank.status, 400);
		assert_eq!(blank.body.message, "Block message is required");

		let _ = block_domain(
			state(),
			admin(&admin_id),
			Path(domain_id.clone()),
			JsonBody(BlockDomainBody {
				message: " Phishing reports ".into(),
			}),
		)
		.await
		.unwrap();
		let (message, source): (Option<String>, Option<String>) = sqlx::query_as(
			"SELECT sending_blocked_message, sending_blocked_source FROM domain WHERE id = $1",
		)
		.bind(&domain_id)
		.fetch_one(&fx.state.db)
		.await
		.unwrap();
		assert_eq!(message.as_deref(), Some("Phishing reports"));
		assert_eq!(source.as_deref(), Some("admin"));

		let _ = unblock_domain(state(), admin(&admin_id), Path(domain_id.clone()))
			.await
			.unwrap();
		let _ = update_domain_status(
			state(),
			admin(&admin_id),
			Path(domain_id.clone()),
			JsonBody(UpdateDomainStatusBody {
				status: models::DomainStatus::Suspended,
				reason: None,
			}),
		)
		.await
		.unwrap();
		let _ = update_domain_cap(
			state(),
			admin(&admin_id),
			Path(domain_id.clone()),
			JsonBody(UpdateDomainCapBody {
				daily_cap_override: Some(500.0),
				reason: Some("trial".into()),
			}),
		)
		.await
		.unwrap();

		assert_eq!(
			fx.audit_actions(&domain_id).await,
			vec![
				"domain.sending_blocked",
				"domain.sending_unblocked",
				"domain.suspended",
				"domain.cap_override_set"
			]
		);

		// A failed audit insert rolls the change back.
		assert!(
			update_domain_cap(
				state(),
				fx.ghost(),
				Path(domain_id.clone()),
				JsonBody(UpdateDomainCapBody {
					daily_cap_override: None,
					reason: None,
				}),
			)
			.await
			.is_err()
		);
		let cap: Option<i32> =
			sqlx::query_scalar("SELECT daily_cap_override FROM domain WHERE id = $1")
				.bind(&domain_id)
				.fetch_one(&fx.state.db)
				.await
				.unwrap();
		assert_eq!(cap, Some(500));

		let missing = unblock_domain(state(), admin(&admin_id), Path(format!("{}_none", fx.tag)))
			.await
			.unwrap_err();
		assert_eq!(missing.status, 404);
	})
	.await;
}
