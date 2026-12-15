//! Webhook handling against the local Postgres, ports of
//! `billing-security-db.test.ts`, `subscription-cancellation.test.ts` and
//! the webhook cases of `billing-audit.test.ts`, driven by Polar-shaped
//! payloads (`test/fixtures/polar/*.json`).
//!
//! Skipped when Postgres is not reachable. Each test creates its own
//! organizations and deletes them (cascading to every billing row) even
//! when it panics.

use std::panic::AssertUnwindSafe;

use chrono::{Duration, NaiveDateTime};
use futures_util::FutureExt;
use reloop_service::{
	billing::{iso, now_millis},
	org_plan::{CREDITS_COLUMNS, OrgCreditsRow, OrgSubscriptionRow, SUBSCRIPTION_COLUMNS},
	pricing::PlanId,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;
use crate::{
	org_billing::get_or_provision_org_billing_tx,
	polar::{PolarProductRef, catalog::CatalogCache, tests::FakePolar},
	routes::billing::checkout::checkout,
	test_support::{ctx, local_db},
};

const DAY: i64 = 24 * 60 * 60 * 1000;

fn days(n: i64) -> Duration {
	Duration::milliseconds(n * DAY)
}

/// `subscriptionEvent` (fixtures/polar/subscription.json).
fn subscription_event(
	org: &str,
	status: Option<&str>,
	plan: &str,
	start: NaiveDateTime,
	end: NaiveDateTime,
	subscription_id: Option<&str>,
) -> PolarEvent {
	let sub = subscription_id.map_or_else(|| format!("sub_{org}"), str::to_string);
	let mut data = json!({
		"id": sub,
		"amount": 2000,
		"currency": "usd",
		"recurring_interval": "month",
		"status": status,
		"current_period_start": iso(start),
		"current_period_end": iso(end),
		"cancel_at_period_end": false,
		"canceled_at": null,
		"customer_id": format!("cus_{org}"),
		"product_id": format!("prod_{plan}"),
		"metadata": { "organization_id": org, "plan_id": plan },
		"customer": { "id": format!("cus_{org}"), "external_id": org, "email": "billing@example.test" },
		"product": { "id": format!("prod_{plan}"), "name": plan, "is_recurring": true, "metadata": { "plan_id": plan } },
	});
	if status.is_none() {
		data.as_object_mut().unwrap().remove("status");
	}
	PolarEvent {
		event_type: "subscription.updated".into(),
		data: data.as_object().cloned().unwrap(),
	}
}

/// `orderEvent` (fixtures/polar/order.json): a paid 10,000-email pack.
fn order_event(org: &str, order_id: &str, extra: Value) -> PolarEvent {
	let mut data = json!({
		"id": order_id,
		"status": "paid",
		"paid": true,
		"subtotal_amount": 500,
		"discount_amount": 0,
		"net_amount": 500,
		"tax_amount": 0,
		"total_amount": 500,
		"refunded_amount": 0,
		"currency": "usd",
		"customer_id": format!("cus_{org}"),
		"product_id": "prod_credits",
		"metadata": { "organization_id": org, "kind": "credits", "emails": "10000" },
		"customer": { "id": format!("cus_{org}"), "external_id": org, "email": "billing@example.test" },
		"product": { "id": "prod_credits", "name": "Email credits", "is_recurring": false, "metadata": { "reloop_kind": "credits" } },
	});
	for (k, v) in extra.as_object().cloned().unwrap_or_default() {
		data[k] = v;
	}
	PolarEvent {
		event_type: "order.paid".into(),
		data: data.as_object().cloned().unwrap(),
	}
}

struct Fixture {
	db: PgPool,
	polar: FakePolar,
	catalog: CatalogCache,
	orgs: std::sync::Mutex<Vec<String>>,
}

impl Fixture {
	fn ctx(&self) -> BillingCtx<'_, FakePolar> {
		ctx(&self.db, &self.polar, &self.catalog)
	}

	async fn handle(&self, event: PolarEvent) -> HandleOutcome {
		handle_event(&self.ctx(), &event).await.unwrap()
	}

	async fn new_org(&self, label: &str) -> String {
		let id = format!("org_test_{label}_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO organization (id, name, slug, created_at, updated_at) VALUES ($1, $1, $1, $2, $2)",
		)
		.bind(&id)
		.bind(now_millis())
		.execute(&self.db)
		.await
		.unwrap();
		self.orgs.lock().unwrap().push(id.clone());
		get_or_provision_org_billing_tx(&self.db, &id)
			.await
			.unwrap();
		id
	}

	/// A Pro org paid through Polar, 5 days into its period.
	async fn paid_org(&self, label: &str) -> (String, NaiveDateTime, NaiveDateTime) {
		let org = self.new_org(label).await;
		let start = now_millis() - days(5);
		let end = start + days(30);
		let outcome = self
			.handle(subscription_event(
				&org,
				Some("active"),
				"individual",
				start,
				end,
				None,
			))
			.await;
		assert_eq!(outcome, HandleOutcome::Applied);
		(org, start, end)
	}

	async fn plan(&self, org: &str) -> (PlanId, i32) {
		let (plan, monthly): (String, i32) = sqlx::query_as(
			"SELECT plan_id::text, monthly_emails FROM organization_plan WHERE organization_id = $1",
		)
		.bind(org)
		.fetch_one(&self.db)
		.await
		.unwrap();
		(PlanId::parse(&plan).unwrap(), monthly)
	}

	async fn credits(&self, org: &str) -> OrgCreditsRow {
		sqlx::query_as(&format!(
			"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE organization_id = $1"
		))
		.bind(org)
		.fetch_one(&self.db)
		.await
		.unwrap()
	}

	async fn subscription(&self, org: &str) -> OrgSubscriptionRow {
		sqlx::query_as(&format!(
			"SELECT {SUBSCRIPTION_COLUMNS} FROM organization_subscription WHERE organization_id = $1"
		))
		.bind(org)
		.fetch_one(&self.db)
		.await
		.unwrap()
	}

	async fn set_credits(&self, org: &str, sql_set: &str) {
		sqlx::query(&format!(
			"UPDATE organization_credits SET {sql_set} WHERE organization_id = $1"
		))
		.bind(org)
		.execute(&self.db)
		.await
		.unwrap();
	}

	async fn periods(&self, org: &str, plan: &str) -> Vec<i32> {
		sqlx::query_scalar(
			"SELECT emails_used FROM billing_period WHERE organization_id = $1 AND plan_id::text = $2",
		)
		.bind(org)
		.bind(plan)
		.fetch_all(&self.db)
		.await
		.unwrap()
	}

	async fn cleanup(&self) {
		let orgs = std::mem::take(&mut *self.orgs.lock().unwrap());
		for org in orgs {
			let _ = sqlx::query("DELETE FROM organization WHERE id = $1")
				.bind(&org)
				.execute(&self.db)
				.await;
		}
	}
}

/// Runs `body` against the local Postgres (skipped when down) and deletes
/// every organization it created, even on panic.
async fn with_db<F>(body: F)
where
	F: AsyncFnOnce(&Fixture),
{
	with_db_polar(FakePolar::default(), body).await;
}

async fn with_db_polar<F>(polar: FakePolar, body: F)
where
	F: AsyncFnOnce(&Fixture),
{
	let Some(db) = local_db().await else {
		return;
	};
	let fixture = Fixture {
		db,
		polar,
		catalog: CatalogCache::default(),
		orgs: Default::default(),
	};
	let result = AssertUnwindSafe(body(&fixture)).catch_unwind().await;
	fixture.cleanup().await;
	if let Err(panic) = result {
		std::panic::resume_unwind(panic);
	}
}

// ─── C1: only paid subscription states grant a plan ───────────────────────

#[tokio::test]
async fn an_incomplete_subscription_leaves_a_free_org_on_free() {
	with_db(async |f| {
		let org = f.new_org("c1_incomplete").await;
		let now = now_millis();
		f.handle(subscription_event(
			&org,
			Some("incomplete"),
			"individual",
			now,
			now + days(30),
			None,
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
		assert_eq!(f.credits(&org).await.monthly_credits, 6_000);
		assert_eq!(f.subscription(&org).await.polar_subscription_id, None);
	})
	.await;
}

#[tokio::test]
async fn unpaid_trialing_and_missing_statuses_do_not_grant() {
	with_db(async |f| {
		let org = f.new_org("c1_unpaid").await;
		let now = now_millis();
		for status in [Some("unpaid"), Some("trialing"), Some("past_due"), None] {
			f.handle(subscription_event(
				&org,
				status,
				"startup",
				now,
				now + days(30),
				None,
			))
			.await;
		}
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
	})
	.await;
}

#[tokio::test]
async fn a_past_due_renewal_keeps_the_plan_without_a_refill() {
	with_db(async |f| {
		let (org, _, end) = f.paid_org("c1_pastdue").await;
		f.set_credits(&org, "credits_used = 1234, credits_remaining = 48766")
			.await;
		let next_end = end + days(30);
		f.handle(subscription_event(
			&org,
			Some("past_due"),
			"individual",
			end,
			next_end,
			None,
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		let sub = f.subscription(&org).await;
		assert_eq!(sub.status, "past_due");
		assert!(sub.past_due_since.is_some());
		assert_eq!(f.credits(&org).await.credits_used, 1234);

		// Paid: the new period starts and credits refill.
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			end,
			next_end,
			None,
		))
		.await;
		let sub = f.subscription(&org).await;
		assert_eq!(sub.status, "active");
		assert_eq!(sub.past_due_since, None);
		let credits = f.credits(&org).await;
		assert_eq!(credits.credits_used, 0);
		assert_eq!(credits.current_period_start, end);
		assert_eq!(f.periods(&org, "individual").await, vec![1234]);
	})
	.await;
}

#[tokio::test]
async fn an_expired_never_paid_subscription_does_not_cancel_the_one_we_hold() {
	with_db(async |f| {
		let (org, _, _) = f.paid_org("c1_expired").await;
		let now = now_millis();
		let other = format!("sub_other_{org}");
		f.handle(subscription_event(
			&org,
			Some("incomplete_expired"),
			"startup",
			now,
			now + days(30),
			Some(&other),
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		assert_eq!(f.subscription(&org).await.status, "active");
	})
	.await;
}

// ─── C2: order events link the real Polar customer ────────────────────────

#[tokio::test]
async fn order_events_link_the_customer_not_the_order() {
	with_db(async |f| {
		let org = f.new_org("c2").await;
		let mut event = order_event(&org, &format!("ord_{org}"), json!({}));
		event.event_type = "order.created".into();
		let customer = format!("cus_real_{org}");
		event.data["customer_id"] = json!(customer);
		event.data["customer"]["id"] = json!(customer);
		f.handle(event).await;
		let linked: Option<String> =
			sqlx::query_scalar("SELECT external_customer_id FROM organization WHERE id = $1")
				.bind(&org)
				.fetch_one(&f.db)
				.await
				.unwrap();
		assert_eq!(linked.as_deref(), Some(customer.as_str()));
		assert_eq!(
			f.subscription(&org).await.polar_customer_id.as_deref(),
			Some(customer.as_str())
		);

		// Another org cannot take the customer over, and the delivery still
		// applies (the TS aborted its transaction on the unique violation).
		let thief = f.new_org("c2_thief").await;
		let mut event = order_event(&thief, &format!("ord_{thief}"), json!({}));
		event.event_type = "order.created".into();
		event.data["customer_id"] = json!(customer);
		event.data["customer"]["id"] = json!(customer);
		assert_eq!(f.handle(event).await, HandleOutcome::Applied);
		let owner: Option<String> =
			sqlx::query_scalar("SELECT id FROM organization WHERE external_customer_id = $1")
				.bind(&customer)
				.fetch_optional(&f.db)
				.await
				.unwrap();
		assert_eq!(owner.as_deref(), Some(org.as_str()));
	})
	.await;
}

// ─── C3: refunds take back unused credits ─────────────────────────────────

async fn bought_pack(f: &Fixture, label: &str) -> (String, String) {
	let org = f.new_org(label).await;
	let order = format!("ord_{org}");
	assert_eq!(
		f.handle(order_event(&org, &order, json!({}))).await,
		HandleOutcome::Applied
	);
	let credits = f.credits(&org).await;
	assert_eq!(credits.prepaid_credits, 10_000);
	assert!(credits.prepaid_expires_at.is_some());
	assert_eq!(f.plan(&org).await.0, PlanId::Payg);
	(org, order)
}

fn refunded(org: &str, order: &str, cents: i64) -> PolarEvent {
	let mut event = order_event(
		org,
		order,
		json!({
			"status": if cents >= 500 { "refunded" } else { "partially_refunded" },
			"refunded_amount": cents,
		}),
	);
	event.event_type = "order.refunded".into();
	event
}

#[tokio::test]
async fn a_redelivered_order_grants_once() {
	with_db(async |f| {
		let (org, order) = bought_pack(f, "c3_dup").await;
		f.handle(order_event(&org, &order, json!({}))).await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 10_000);
		let reason: String = sqlx::query_scalar(
			"SELECT reason FROM credit_ledger WHERE organization_id = $1 AND reference_id = $2",
		)
		.bind(&org)
		.bind(&order)
		.fetch_one(&f.db)
		.await
		.unwrap();
		assert_eq!(reason, "Bought 10,000 email credits");
	})
	.await;
}

#[tokio::test]
async fn a_full_refund_revokes_what_is_left_never_below_zero() {
	with_db(async |f| {
		let (org, order) = bought_pack(f, "c3_full").await;
		f.set_credits(&org, "prepaid_credits = 6000").await; // 4,000 used
		f.handle(refunded(&org, &order, 500)).await;
		f.handle(refunded(&org, &order, 500)).await; // redelivery

		assert_eq!(f.credits(&org).await.prepaid_credits, 0);
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
		let steps: Vec<(i32, String)> = sqlx::query_as(
			"SELECT delta, reason FROM credit_ledger WHERE organization_id = $1 AND entry_type = 'refund'",
		)
		.bind(&org)
		.fetch_all(&f.db)
		.await
		.unwrap();
		assert_eq!(steps.len(), 1);
		assert_eq!(steps[0].0, -6_000);
		assert!(steps[0].1.contains("4,000 already used"), "{}", steps[0].1);
	})
	.await;
}

#[tokio::test]
async fn partial_refunds_revoke_their_share_once_each() {
	with_db(async |f| {
		let (org, order) = bought_pack(f, "c3_partial").await;
		f.handle(refunded(&org, &order, 100)).await; // 20%
		assert_eq!(f.credits(&org).await.prepaid_credits, 8_000);
		f.handle(refunded(&org, &order, 300)).await; // 60% in total
		assert_eq!(f.credits(&org).await.prepaid_credits, 4_000);
		f.handle(refunded(&org, &order, 100)).await; // stale
		assert_eq!(f.credits(&org).await.prepaid_credits, 4_000);
		assert_eq!(f.plan(&org).await.0, PlanId::Payg);
	})
	.await;
}

// ─── C4: credit packs grant only what was paid for ────────────────────────

#[tokio::test]
async fn a_full_discount_grants_nothing() {
	with_db(async |f| {
		let org = f.new_org("c4_discount").await;
		f.handle(order_event(
			&org,
			&format!("ord_{org}"),
			json!({ "discount_amount": 500, "net_amount": 0, "total_amount": 0 }),
		))
		.await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 0);
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
	})
	.await;
}

#[tokio::test]
async fn a_partial_payment_grants_what_it_paid_for() {
	with_db(async |f| {
		let org = f.new_org("c4_partial").await;
		f.handle(order_event(
			&org,
			&format!("ord_{org}"),
			json!({ "net_amount": 150 }),
		))
		.await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 3_000);
	})
	.await;
}

#[tokio::test]
async fn non_usd_unpaid_and_foreign_product_orders_grant_nothing() {
	with_db(async |f| {
		let org = f.new_org("c4_reject").await;
		let cases = [
			(json!({ "currency": "jpy" }), "unsupported_currency"),
			(json!({ "paid": false }), "order_not_paid"),
			(
				json!({ "product_id": "prod_sticker", "product": { "id": "prod_sticker", "name": "Sticker", "metadata": {} } }),
				"not_credits_product",
			),
		];
		for (i, (extra, reason)) in cases.into_iter().enumerate() {
			let outcome = f
				.handle(order_event(&org, &format!("ord_{org}_{i}"), extra))
				.await;
			assert_eq!(outcome, HandleOutcome::Skipped(reason));
		}
		assert_eq!(f.credits(&org).await.prepaid_credits, 0);
	})
	.await;
}

#[tokio::test]
async fn metadata_naming_another_org_than_the_customer_grants_nothing() {
	with_db(async |f| {
		let victim = f.new_org("c4_victim").await;
		let payer = f.new_org("c4_payer").await;
		let mut event = order_event(&payer, &format!("ord_{payer}"), json!({}));
		event.data["metadata"]["organization_id"] = json!(victim);
		assert_eq!(
			f.handle(event).await,
			HandleOutcome::Skipped("organization_not_found")
		);
		assert_eq!(f.credits(&victim).await.prepaid_credits, 0);
		assert_eq!(f.credits(&payer).await.prepaid_credits, 0);

		// An organization that does not exist is not provisioned.
		let ghost = format!("org_ghost_{}", cuid2::create_id());
		let mut event = order_event(&ghost, "ord_ghost", json!({}));
		event.data["customer"]["external_id"] = json!(ghost);
		assert_eq!(
			f.handle(event).await,
			HandleOutcome::Skipped("organization_not_found")
		);
	})
	.await;
}

// ─── Cancellation ─────────────────────────────────────────────────────────

#[tokio::test]
async fn a_revoked_subscription_moves_the_org_to_free() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("revoke").await;
		f.set_credits(&org, "credits_used = 700, credits_remaining = 49300")
			.await;
		f.handle(subscription_event(
			&org,
			Some("revoked"),
			"individual",
			start,
			end,
			None,
		))
		.await;
		let (plan, monthly) = f.plan(&org).await;
		assert_eq!((plan, monthly), (PlanId::Free, 6_000));
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 6_000);
		assert_eq!(credits.credits_remaining, 6_000);
		assert_eq!(credits.credits_used, 0);
		let sub = f.subscription(&org).await;
		assert_eq!(sub.plan_id, PlanId::Free);
		assert_eq!(sub.status, "cancelled");
		assert!(sub.canceled_at.is_some());
		assert_eq!(f.periods(&org, "individual").await, vec![700]);

		// A duplicate revoke does not reset free usage again.
		f.set_credits(&org, "credits_used = 25, credits_remaining = 5975")
			.await;
		f.handle(subscription_event(
			&org,
			Some("revoked"),
			"individual",
			start,
			end,
			None,
		))
		.await;
		assert_eq!(f.credits(&org).await.credits_used, 25);
		assert_eq!(f.periods(&org, "individual").await.len(), 1);
	})
	.await;
}

#[tokio::test]
async fn cancel_at_period_end_keeps_the_paid_plan() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("period_end").await;
		let mut event = subscription_event(&org, Some("active"), "individual", start, end, None);
		event.data["cancel_at_period_end"] = json!(true);
		f.handle(event).await;
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		assert_eq!(f.credits(&org).await.monthly_credits, 50_000);
		assert!(f.subscription(&org).await.cancel_at_period_end);
	})
	.await;
}

#[tokio::test]
async fn a_late_cancel_of_an_old_subscription_does_not_downgrade() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("stale").await;
		let revoked = subscription_event(&org, Some("revoked"), "individual", start, end, None);
		f.handle(revoked.clone()).await;
		let new = format!("sub_new_{org}");
		let new_start = now_millis() + Duration::seconds(1);
		f.handle(subscription_event(
			&org,
			Some("active"),
			"startup",
			new_start,
			new_start + days(30),
			Some(&new),
		))
		.await;
		// The old subscription's end is delivered again, late.
		f.handle(revoked).await;
		assert_eq!(f.plan(&org).await.0, PlanId::Startup);
		let sub = f.subscription(&org).await;
		assert_eq!(sub.status, "active");
		assert_eq!(sub.polar_subscription_id.as_deref(), Some(new.as_str()));
	})
	.await;
}

// ─── Adoption of a subscription we do not hold ────────────────────────────

/// Two checkouts paid while Free: the second subscription is never adopted
/// next to the live one, so toggling either cannot refill the allowance.
#[tokio::test]
async fn a_second_live_subscription_is_not_adopted() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("adopt_second").await;
		f.set_credits(&org, "credits_used = 50000, credits_remaining = 0")
			.await;
		let other = format!("sub_other_{org}");
		for _ in 0..2 {
			let mut event = subscription_event(
				&org,
				Some("active"),
				"startup",
				start + days(1),
				end + days(1),
				Some(&other),
			);
			event.data["cancel_at_period_end"] = json!(true);
			assert_eq!(
				f.handle(event).await,
				HandleOutcome::Skipped("second_subscription")
			);
			// The held one, toggled too, keeps its period: no refill.
			f.handle(subscription_event(
				&org,
				Some("active"),
				"individual",
				start,
				end,
				None,
			))
			.await;
		}
		let credits = f.credits(&org).await;
		assert_eq!(
			(credits.credits_used, credits.credits_remaining),
			(50_000, 0)
		);
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		assert_eq!(
			f.subscription(&org).await.polar_subscription_id,
			Some(format!("sub_{org}"))
		);
	})
	.await;
}

/// Retries deliver `revoked` before `active` for a subscription we never
/// held: the late `active` does not revive it.
#[tokio::test]
async fn an_ended_subscription_is_never_adopted_later() {
	with_db(async |f| {
		let org = f.new_org("adopt_ended").await;
		let now = now_millis();
		let sub = format!("sub_late_{org}");
		f.handle(subscription_event(
			&org,
			Some("revoked"),
			"individual",
			now,
			now + days(30),
			Some(&sub),
		))
		.await;
		let outcome = f
			.handle(subscription_event(
				&org,
				Some("active"),
				"individual",
				now,
				now + days(30),
				Some(&sub),
			))
			.await;
		assert_eq!(outcome, HandleOutcome::Skipped("subscription_ended"));
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
		assert_eq!(f.credits(&org).await.monthly_credits, 6_000);
		assert_eq!(f.subscription(&org).await.polar_subscription_id, None);
	})
	.await;
}

#[tokio::test]
async fn a_subscription_without_a_known_plan_is_not_adopted() {
	with_db(async |f| {
		let org = f.new_org("adopt_unknown").await;
		let now = now_millis();
		let mut event =
			subscription_event(&org, Some("active"), "platinum", now, now + days(30), None);
		event.data["product"]["name"] = json!("Sticker");
		assert_eq!(
			f.handle(event).await,
			HandleOutcome::Skipped("unknown_plan")
		);
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
		assert_eq!(f.subscription(&org).await.polar_subscription_id, None);
		assert_eq!(f.credits(&org).await.monthly_credits, 6_000);
	})
	.await;
}

// ─── Local rollover of an unpaid Polar subscription ──────────────────────

#[tokio::test]
async fn an_unpaid_renewal_rolls_over_to_the_free_allowance_until_paid() {
	with_db(async |f| {
		let (org, _, end) = f.paid_org("rollover_unpaid").await;
		// Renewal failed: Polar says past_due for the next period.
		f.handle(subscription_event(
			&org,
			Some("past_due"),
			"individual",
			end,
			end + days(30),
			None,
		))
		.await;
		// The period ends locally before Polar sends anything else.
		let now = now_millis();
		f.set_credits(
			&org,
			&format!(
				"current_period_start = '{}', current_period_end = '{}', credits_used = 700",
				now - days(31),
				now - days(1)
			),
		)
		.await;
		let billing = get_or_provision_org_billing_tx(&f.db, &org).await.unwrap();
		assert_eq!(billing.credits.monthly_credits, 6_000);
		assert_eq!(billing.credits.credits_remaining, 6_000);
		assert_eq!(billing.plan.plan_id, PlanId::Individual);
		let rolled_start = billing.credits.current_period_start;

		// Paid now, for the period the rollover opened: topped up to the
		// plan, keeping what was used.
		f.set_credits(&org, "credits_used = 100, credits_remaining = 5900")
			.await;
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			rolled_start,
			billing.credits.current_period_end,
			None,
		))
		.await;
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 50_000);
		assert_eq!(credits.credits_remaining, 49_900);
		assert_eq!(credits.credits_used, 100);
	})
	.await;
}

// ─── Refund before grant ──────────────────────────────────────────────────

#[tokio::test]
async fn a_refund_delivered_before_the_grant_is_applied_by_the_grant() {
	with_db(async |f| {
		let org = f.new_org("refund_first").await;
		let order = format!("ord_{org}");
		assert_eq!(
			f.handle(refunded(&org, &order, 500)).await,
			HandleOutcome::Applied
		);
		f.handle(refunded(&org, &order, 500)).await; // redelivery
		assert_eq!(f.credits(&org).await.prepaid_credits, 0);
		f.handle(order_event(&org, &order, json!({}))).await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 0);
		assert_eq!(f.plan(&org).await.0, PlanId::Free);
		// Later deliveries change nothing.
		f.handle(refunded(&org, &order, 500)).await;
		f.handle(order_event(&org, &order, json!({}))).await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 0);

		// A partial refund first: the grant keeps the unrefunded share, and
		// a later, larger refund takes only the difference.
		let org = f.new_org("refund_first_partial").await;
		let order = format!("ord_{org}");
		f.handle(refunded(&org, &order, 100)).await; // 20%
		f.handle(order_event(&org, &order, json!({}))).await;
		assert_eq!(f.credits(&org).await.prepaid_credits, 8_000);
		assert_eq!(f.plan(&org).await.0, PlanId::Payg);
		f.handle(refunded(&org, &order, 300)).await; // 60% in total
		assert_eq!(f.credits(&org).await.prepaid_credits, 4_000);
	})
	.await;
}

#[tokio::test]
async fn resubscribing_after_a_downgrade_restores_the_paid_plan() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("resubscribe").await;
		f.handle(subscription_event(
			&org,
			Some("revoked"),
			"individual",
			start,
			end,
			None,
		))
		.await;
		let again = format!("sub_again_{org}");
		let new_start = now_millis() + Duration::seconds(1);
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			new_start,
			new_start + days(30),
			Some(&again),
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		assert_eq!(f.credits(&org).await.credits_remaining, 50_000);
		assert_eq!(f.subscription(&org).await.status, "active");
	})
	.await;
}

// ─── Renewals and plan changes (billing-audit P*) ─────────────────────────

#[tokio::test]
async fn subscribing_to_pro_gives_a_fresh_paid_period() {
	with_db(async |f| {
		let org = f.new_org("p2").await;
		f.set_credits(&org, "credits_used = 150, credits_remaining = 5850")
			.await;
		let start = now_millis();
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			start,
			start + days(30),
			None,
		))
		.await;
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 50_000);
		assert_eq!(credits.credits_remaining, 50_000);
		assert_eq!(credits.credits_used, 0);
		assert_eq!(f.periods(&org, "free").await, vec![150]);
	})
	.await;
}

#[tokio::test]
async fn renewals_record_the_period_once_and_never_go_backwards() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("p5").await;
		f.set_credits(&org, "credits_used = 52500, credits_remaining = 0")
			.await;
		let renewal = subscription_event(
			&org,
			Some("active"),
			"individual",
			end,
			end + days(30),
			None,
		);
		f.handle(renewal.clone()).await;
		f.set_credits(&org, "credits_used = 10, credits_remaining = 49990")
			.await;
		f.handle(renewal).await; // duplicate delivery
		assert_eq!(f.credits(&org).await.credits_used, 10);
		let overage: i32 = sqlx::query_scalar(
			"SELECT emails_overage FROM billing_period WHERE organization_id = $1 AND emails_used = 52500",
		)
		.bind(&org)
		.fetch_one(&f.db)
		.await
		.unwrap();
		assert_eq!(overage, 2_500);

		// The older period arrives late: ignored.
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			start,
			end,
			None,
		))
		.await;
		let credits = f.credits(&org).await;
		assert_eq!(credits.current_period_start, end);
		assert_eq!(credits.credits_used, 10);
	})
	.await;
}

/// An upgrade applies now and keeps usage; a cheaper product reported
/// mid-period waits for the renewal.
#[tokio::test]
async fn an_upgrade_applies_now_and_a_downgrade_waits_for_renewal() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("p8").await; // 25 of 30 days left
		f.set_credits(&org, "credits_used = 40000, credits_remaining = 10000")
			.await;
		f.handle(subscription_event(
			&org,
			Some("active"),
			"startup",
			start,
			end,
			None,
		))
		.await;
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 100_000);
		assert_eq!(credits.credits_used, 40_000);
		// Pro → Growth with 40,000 used: still 40,000 used, 60,000 left.
		assert_eq!(credits.credits_remaining, 60_000);

		// Burn most of it; Polar then reports the cheaper product in the same
		// period: nothing changes until the period ends.
		f.set_credits(
			&org,
			"credits_used = 80000, credits_remaining = credits_remaining - 40000",
		)
		.await;
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			start,
			end,
			None,
		))
		.await;
		assert_eq!(f.plan(&org).await, (PlanId::Startup, 100_000));
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 100_000);
		assert_eq!(credits.credits_remaining, 20_000);
		assert_eq!(credits.credits_used, 80_000);

		// The renewal on the cheaper product: Pro with a fresh Pro allowance.
		f.handle(subscription_event(
			&org,
			Some("active"),
			"individual",
			end,
			end + days(30),
			None,
		))
		.await;
		assert_eq!(f.plan(&org).await, (PlanId::Individual, 50_000));
		let credits = f.credits(&org).await;
		assert_eq!(credits.credits_remaining, 50_000);
		assert_eq!(credits.credits_used, 0);
	})
	.await;
}

/// Prepaid-funded sends count in `credits_used` but are not charged to the
/// new plan again, and a top-up survives the change.
#[tokio::test]
async fn an_upgrade_keeps_prepaid_funded_usage_and_top_ups() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("p8_prepaid").await;
		// 50,000 monthly + 10,000 prepaid sent; a 3,000 top-up left.
		f.set_credits(&org, "credits_used = 60000, credits_remaining = 3000")
			.await;
		f.handle(subscription_event(
			&org,
			Some("active"),
			"startup",
			start,
			end,
			None,
		))
		.await;
		assert_eq!(f.credits(&org).await.credits_remaining, 53_000);
	})
	.await;
}

#[tokio::test]
async fn an_unknown_status_keeps_status_and_plan() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("p12").await;
		f.handle(subscription_event(
			&org,
			Some("something_new"),
			"startup",
			start,
			end,
			None,
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);
		assert_eq!(f.subscription(&org).await.status, "active");
	})
	.await;
}

// ─── H1: webhooks never erase a concurrent reservation ────────────────────

#[tokio::test]
async fn a_mid_period_upgrade_counts_a_reservation_made_while_it_ran() {
	with_db(async |f| {
		let (org, start, end) = f.paid_org("h1_upgrade").await;
		// A send holds the credits row and reserves 1,000.
		let mut send = f.db.begin().await.unwrap();
		sqlx::query("SELECT id FROM organization_credits WHERE organization_id = $1 FOR UPDATE")
			.bind(&org)
			.execute(&mut *send)
			.await
			.unwrap();
		let billing_ctx = f.ctx();
		let event = subscription_event(&org, Some("active"), "startup", start, end, None);
		let upgrade = handle_event(&billing_ctx, &event);
		let commit_send = async {
			tokio::time::sleep(std::time::Duration::from_millis(300)).await;
			sqlx::query(
				"UPDATE organization_credits SET credits_used = credits_used + 1000, \
				 credits_remaining = credits_remaining - 1000 WHERE organization_id = $1",
			)
			.bind(&org)
			.execute(&mut *send)
			.await
			.unwrap();
			send.commit().await.unwrap();
		};
		let (outcome, ()) = tokio::join!(upgrade, commit_send);
		assert_eq!(outcome.unwrap(), HandleOutcome::Applied);
		let credits = f.credits(&org).await;
		let (plan, monthly) = f.plan(&org).await;
		assert_eq!(plan, PlanId::Startup);
		assert_eq!(monthly, 100_000);
		assert_eq!(credits.credits_used, 1_000);
		assert_eq!(credits.credits_remaining, 99_000);
	})
	.await;
}

// ─── H4: no second subscription next to a live one ────────────────────────

#[tokio::test]
async fn no_second_subscription_while_a_past_due_one_is_live() {
	with_db_polar(plan_products(), async |f| {
		let (org, _, _) = f.paid_org("h4").await;
		sqlx::query(
			"UPDATE organization_subscription SET status = 'past_due', past_due_since = now() \
			 WHERE organization_id = $1",
		)
		.bind(&org)
		.execute(&f.db)
		.await
		.unwrap();
		let e = checkout(&f.ctx(), &org, "startup", async { Ok(()) })
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 409);
		assert_eq!(f.polar.calls("create_checkout"), 0);
		assert_eq!(f.polar.calls("update_subscription"), 0);

		// Active again: the plan changes on the existing subscription.
		sqlx::query(
			"UPDATE organization_subscription SET status = 'active', past_due_since = NULL \
			 WHERE organization_id = $1",
		)
		.bind(&org)
		.execute(&f.db)
		.await
		.unwrap();
		let response = checkout(&f.ctx(), &org, "startup", async { Ok(()) })
			.await
			.unwrap();
		assert_eq!(response.checkout_id, "sub_updated");
		assert_eq!(response.url, "https://example.test/ok");
		assert_eq!(f.polar.calls("create_checkout"), 0);
		assert_eq!(f.polar.calls("update_subscription"), 1);

		// Already on the plan.
		let e = checkout(&f.ctx(), &org, "individual", async { Ok(()) })
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 409);
		assert_eq!(e.body.message, "Already on this plan");
	})
	.await;
}

// ─── Checkout: downgrades and a held subscription Polar lost ──────────────

fn plan_products() -> FakePolar {
	let product = |id: &str, name: &str, plan: &str| PolarProductRef {
		id: id.into(),
		name: name.into(),
		metadata: json!({ "plan_id": plan }).as_object().cloned().unwrap(),
	};
	FakePolar {
		products: vec![
			product("prod_individual", "Pro", "individual"),
			product("prod_startup", "Growth", "startup"),
		],
		..FakePolar::enabled()
	}
}

/// A Growth org paid through Polar, one day into its period.
async fn growth_org(f: &Fixture, label: &str) -> (String, NaiveDateTime, NaiveDateTime) {
	let org = f.new_org(label).await;
	let start = now_millis() - days(1);
	let end = start + days(30);
	f.handle(subscription_event(
		&org,
		Some("active"),
		"startup",
		start,
		end,
		None,
	))
	.await;
	(org, start, end)
}

/// Downgrades are not offered: checkout refuses a cheaper plan before
/// calling Polar, and nothing changes here.
#[tokio::test]
async fn a_downgrade_is_refused() {
	with_db_polar(plan_products(), async |f| {
		let (org, _, _) = growth_org(f, "downgrade_refused").await;
		f.set_credits(&org, "credits_used = 95000, credits_remaining = 5000")
			.await;
		let e = checkout(&f.ctx(), &org, "individual", async { Ok(()) })
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 409);
		assert_eq!(e.body.message, "Downgrades aren't available");
		assert_eq!(f.polar.calls("update_subscription"), 0);
		assert_eq!(f.polar.calls("create_checkout"), 0);
		assert_eq!(f.plan(&org).await, (PlanId::Startup, 100_000));
		let credits = f.credits(&org).await;
		assert_eq!(credits.credits_remaining, 5_000);
		assert_eq!(credits.credits_used, 95_000);
	})
	.await;
}

/// The renewal still applies the scheduled downgrade when the local
/// rollover already opened the new period (on Growth) before Polar's event
/// arrived, and a replay of it changes nothing.
#[tokio::test]
async fn a_renewal_after_a_local_rollover_applies_the_downgrade() {
	with_db_polar(plan_products(), async |f| {
		let (org, _, end) = growth_org(f, "downgrade_after_rollover").await;
		let next_end = end + days(30);
		// What `roll_over_period` leaves: the next period, refilled on Growth,
		// with some sends already in it.
		f.set_credits(
			&org,
			&format!(
				"current_period_start = '{}', current_period_end = '{}', \
				 credits_used = 1000, credits_remaining = 99000",
				iso(end),
				iso(next_end)
			),
		)
		.await;
		sqlx::query(
			"UPDATE organization_subscription SET current_period_start = $2, \
			 current_period_end = $3 WHERE organization_id = $1",
		)
		.bind(&org)
		.bind(end)
		.bind(next_end)
		.execute(&f.db)
		.await
		.unwrap();

		let renewal = subscription_event(&org, Some("active"), "individual", end, next_end, None);
		f.handle(renewal.clone()).await;
		assert_eq!(f.plan(&org).await, (PlanId::Individual, 50_000));
		let credits = f.credits(&org).await;
		assert_eq!(credits.monthly_credits, 50_000);
		assert_eq!(credits.credits_used, 1_000);
		assert_eq!(credits.credits_remaining, 49_000);

		f.handle(renewal).await;
		assert_eq!(f.credits(&org).await.credits_remaining, 49_000);
	})
	.await;
}

#[tokio::test]
async fn a_held_subscription_polar_lost_is_ended_so_the_new_one_is_adopted() {
	let polar = FakePolar {
		update_error: Some((404, "Not found")),
		..plan_products()
	};
	with_db_polar(polar, async |f| {
		let (org, _, _) = f.paid_org("lost_sub").await;
		let response = checkout(&f.ctx(), &org, "startup", async { Ok(()) })
			.await
			.unwrap();
		assert_eq!(response.checkout_id, "chk_1");
		let sub = f.subscription(&org).await;
		assert_eq!(sub.status, "cancelled");
		assert_eq!(f.plan(&org).await.0, PlanId::Individual);

		let new = format!("sub_new_{org}");
		let now = now_millis() + Duration::seconds(1);
		f.handle(subscription_event(
			&org,
			Some("active"),
			"startup",
			now,
			now + days(30),
			Some(&new),
		))
		.await;
		assert_eq!(f.plan(&org).await.0, PlanId::Startup);
		assert_eq!(
			f.subscription(&org).await.polar_subscription_id.as_deref(),
			Some(new.as_str())
		);
		// The lost one never comes back.
		let old = format!("sub_{org}");
		let outcome = f
			.handle(subscription_event(
				&org,
				Some("active"),
				"individual",
				now,
				now + days(30),
				Some(&old),
			))
			.await;
		assert_eq!(outcome, HandleOutcome::Skipped("subscription_ended"));
	})
	.await;
}

#[tokio::test]
async fn a_refused_plan_change_does_not_open_a_second_subscription() {
	let polar = FakePolar {
		update_error: Some((422, "Subscription is not active")),
		..plan_products()
	};
	with_db_polar(polar, async |f| {
		let (org, _, _) = f.paid_org("refused_change").await;
		let e = checkout(&f.ctx(), &org, "startup", async { Ok(()) })
			.await
			.unwrap_err();
		assert_eq!(e.status.as_u16(), 409);
		assert_eq!(f.polar.calls("create_checkout"), 0);
		assert_eq!(f.subscription(&org).await.status, "active");
	})
	.await;
}
