//! Sending-IP lifecycle against the local Postgres. Opt-in:
//! `ADMIN_DB_TESTS=1` (see `test_db.rs`).

use axum::extract::{Path, State};

use super::*;
use crate::test_db::{admin, with_db};

fn test_address() -> String {
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.unwrap()
		.as_nanos();
	format!(
		"2001:db8:{:x}:{:x}::{:x}",
		(nanos >> 32) & 0xffff,
		(nanos >> 16) & 0xffff,
		nanos & 0xffff
	)
}

#[test]
fn unique_violations_are_detected_only_for_database_errors() {
	assert!(!is_unique_violation(&sqlx::Error::RowNotFound));
}

#[tokio::test]
async fn register_assign_warm_up_and_unassign() {
	with_db(|fx| async move {
		let admin_id = fx.new_user("sip_admin", "super-admin").await;
		let org = fx.new_org("sip").await;
		let state = || State(fx.state.clone());
		let actor = || admin(&admin_id);
		let address = test_address();

		let created = create_sending_ip(
			state(),
			actor(),
			JsonBody(CreateSendingIpBody {
				address: address.to_uppercase(),
				hostname: " MTA-Test.Example.test ".into(),
				kind: models::SendingIpKind::Dedicated,
				notes: None,
			}),
		)
		.await
		.unwrap()
		.0;
		fx.track("sending_ip", &created.id);
		assert!(created.id.starts_with("sip_"));
		assert_eq!(created.address, address);
		assert_eq!(created.hostname, "mta-test.example.test");
		assert!(created.assignment.is_none());

		let duplicate = create_sending_ip(
			state(),
			actor(),
			JsonBody(CreateSendingIpBody {
				address: address.clone(),
				hostname: "mta.example.test".into(),
				kind: models::SendingIpKind::Dedicated,
				notes: None,
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(duplicate.status, 409);

		let assign = || AssignSendingIpBody {
			organization_id: org.clone(),
			is_primary: None,
			overflow: Some(WarmupOverflow::Defer),
			start_warmup: None,
		};
		if !reloop_service::billing::is_self_hosted() {
			let refused = assign_sending_ip(
				state(),
				actor(),
				Path(created.id.clone()),
				JsonBody(assign()),
			)
			.await
			.unwrap_err();
			assert_eq!(refused.status, 403);
			sqlx::query(
				"INSERT INTO organization_plan (id, organization_id, dedicated_ip_count) VALUES ($1, $2, 1)",
			)
			.bind(format!("{org}_plan"))
			.bind(&org)
			.execute(&fx.state.db)
			.await
			.unwrap();
		}

		let assigned = assign_sending_ip(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(assign()),
		)
		.await
		.unwrap()
		.0;
		let assignment = assigned.assignment.expect("assigned");
		assert!(assignment.is_primary);
		assert_eq!(assignment.organization_id, org);
		let warmup = assignment.warmup.expect("warm-up started");
		assert_eq!(warmup.status, "active");
		assert_eq!(warmup.overflow, "defer");
		assert_eq!(warmup.day, 1);
		assert_eq!(warmup.daily_cap, Some(200));

		let again = assign_sending_ip(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(assign()),
		)
		.await
		.unwrap_err();
		assert_eq!(again.status, 409);

		let paused = warmup_action(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(WarmupActionBody {
				action: warmup::WarmupAction::Pause,
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(paused.assignment.unwrap().warmup.unwrap().status, "paused");
		let invalid = warmup_action(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(WarmupActionBody {
				action: warmup::WarmupAction::Pause,
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(invalid.status, 409);

		let kind_change = update_sending_ip(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(UpdateSendingIpBody {
				hostname: None,
				kind: Some(models::SendingIpKind::Shared),
				status: None,
				notes: None,
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(kind_change.body.message, "IP is assigned");

		let noted = update_sending_ip(
			state(),
			actor(),
			Path(created.id.clone()),
			JsonBody(UpdateSendingIpBody {
				hostname: None,
				kind: None,
				status: None,
				notes: Some(Some("rack 4".into())),
			}),
		)
		.await
		.unwrap()
		.0;
		assert_eq!(noted.notes.as_deref(), Some("rack 4"));

		let org_list = list_organization_sending_ips(state(), actor(), Path(org.clone()))
			.await
			.unwrap()
			.0;
		assert_eq!(org_list.assigned_count, 1);
		assert_eq!(org_list.items[0].id, created.id);

		let unassigned = unassign_sending_ip(state(), actor(), Path(created.id.clone()))
			.await
			.unwrap()
			.0;
		assert!(unassigned.assignment.is_none());
		let not_assigned = unassign_sending_ip(state(), actor(), Path(created.id.clone()))
			.await
			.unwrap_err();
		assert_eq!(not_assigned.status, 409);

		let missing = update_sending_ip(
			state(),
			actor(),
			Path(format!("{}_none", fx.tag)),
			JsonBody(UpdateSendingIpBody {
				hostname: None,
				kind: None,
				status: None,
				notes: None,
			}),
		)
		.await
		.unwrap_err();
		assert_eq!(missing.status, 404);

		assert_eq!(
			fx.audit_actions(&created.id).await,
			vec![
				"sending_ip.create",
				"sending_ip.assign",
				"sending_ip.warmup.pause",
				"sending_ip.update",
				"sending_ip.unassign"
			]
		);
	})
	.await;
}
