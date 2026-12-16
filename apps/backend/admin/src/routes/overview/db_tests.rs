//! `GET /v1/overview/metrics` against a real Postgres. Opt-in:
//! `ADMIN_DB_TESTS=1 cargo test -p be-admin`.
//!
//! Every seeded row is dated in June 2001 and the metrics are computed "as
//! of" 2001-06-15 12:00, so the range-based counts see only this test's
//! rows and can be asserted exactly. Point-in-time counts (suspects, pauses,
//! paying organizations) include the rest of the local database and are
//! asserted as lower bounds.

use chrono::{Duration, NaiveDate, NaiveDateTime};
use sqlx::PgPool;

use super::{
	metrics::load_metrics,
	models::{AnalyticsRange, CountPair},
};
use crate::test_db::{Fixture, with_db};

fn now() -> NaiveDateTime {
	NaiveDate::from_ymd_opt(2001, 6, 15)
		.unwrap()
		.and_hms_opt(12, 0, 0)
		.unwrap()
}

async fn set_created(pool: &PgPool, table: &str, id: &str, at: NaiveDateTime) {
	sqlx::query(&format!(
		r#"UPDATE {table} SET created_at = $2 WHERE id = $1"#
	))
	.bind(id)
	.bind(at)
	.execute(pool)
	.await
	.expect("backdate row");
}

/// A domain of `org` owned by `user`; `verified` makes it `active`.
async fn domain(fx: &Fixture, org: &str, user: &str, verified: bool) -> String {
	sqlx::query_scalar(
		r#"INSERT INTO domain (id, domain, organization_id, user_id, status, created_at, updated_at)
		VALUES ('dom_' || $1, $1 || '.example.test', $1, $2, $3::domain_status, now(), now())
		RETURNING id"#,
	)
	.bind(org)
	.bind(user)
	.bind(if verified { "active" } else { "pending" })
	.fetch_one(&fx.state.db)
	.await
	.expect("insert domain")
}

/// `n` emails of `org` in `status`, created at `at`; returns their ids.
#[allow(clippy::too_many_arguments)]
async fn emails(
	fx: &Fixture,
	org: &str,
	domain_id: &str,
	label: &str,
	n: i32,
	status: &str,
	error: Option<&str>,
	at: NaiveDateTime,
) -> Vec<String> {
	sqlx::query_scalar(
		r#"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email,
			to_emails, subject, status, error_message, created_at, updated_at)
		SELECT $1 || '_' || $3 || '_' || g, $1 || '_' || $3 || '_' || g || '@msg', $1, $2,
			'from@example.test', '["to@example.test"]'::jsonb, 'Subject',
			$5::email_status, $6, $7, $7
		FROM generate_series(1, $4) g
		RETURNING id"#,
	)
	.bind(org)
	.bind(domain_id)
	.bind(format!("{}_{label}", fx.tag))
	.bind(n)
	.bind(status)
	.bind(error)
	.bind(at)
	.fetch_all(&fx.state.db)
	.await
	.expect("insert emails")
}

async fn event(pool: &PgPool, email_log_id: &str, kind: &str, at: NaiveDateTime) {
	sqlx::query(
		"INSERT INTO email_event (id, email_log_id, type, created_at)
		VALUES ('ev_' || md5(random()::text), $1, $2::email_event_type, $3)",
	)
	.bind(email_log_id)
	.bind(kind)
	.bind(at)
	.execute(pool)
	.await
	.expect("insert event");
}

async fn credits_row(pool: &PgPool, org: &str) -> String {
	sqlx::query_scalar(
		"INSERT INTO organization_credits (id, organization_id, current_period_end)
		VALUES ('ocr_' || $1, $1, now() + interval '30 days') RETURNING id",
	)
	.bind(org)
	.fetch_one(pool)
	.await
	.expect("insert credits")
}

async fn ledger(
	pool: &PgPool,
	org: &str,
	credits_id: &str,
	entry_type: &str,
	delta: i32,
	reference: Option<&str>,
	at: NaiveDateTime,
) {
	sqlx::query(
		"INSERT INTO credit_ledger (id, organization_id, organization_credits_id, entry_type,
			delta, balance_after, reference_id, created_at)
		VALUES ('cld_' || md5(random()::text), $1, $2, $3::ledger_entry_type, $4, 0, $5, $6)",
	)
	.bind(org)
	.bind(credits_id)
	.bind(entry_type)
	.bind(delta)
	.bind(reference)
	.bind(at)
	.execute(pool)
	.await
	.expect("insert ledger row");
}

#[tokio::test]
async fn metrics_count_the_seeded_ranges_exactly() {
	with_db(|fx| async move {
		let pool = fx.state.db.clone();
		let n = now();
		let ago = |hours: i64| n - Duration::hours(hours);

		// Users: one signup in the current 7 days, one in the 7 before.
		let owner = fx.new_user("owner", "user").await;
		set_created(&pool, "\"user\"", &owner, ago(24)).await;
		let older = fx.new_user("older", "user").await;
		set_created(&pool, "\"user\"", &older, ago(24 * 10)).await;

		// A: new this range, verified, sends within 24h, over the bounce
		// threshold (10 / 134 = 7.5%), with an active reputation pause.
		let a = fx.new_org("a").await;
		set_created(&pool, "organization", &a, ago(49)).await;
		let a_dom = domain(&fx, &a, &owner, true).await;
		let delivered = emails(&fx, &a, &a_dom, "a_ok", 120, "delivered", None, ago(48)).await;
		emails(&fx, &a, &a_dom, "a_bounce", 10, "bounced", None, ago(48)).await;
		emails(&fx, &a, &a_dom, "a_spam", 1, "spam", None, ago(48)).await;
		let transmit = Some("Failed to transmit email. KumoMTA server rejected the request");
		let failed_at = n - Duration::minutes(30);
		emails(&fx, &a, &a_dom, "a_fail", 3, "failed", transmit, failed_at).await;
		// Five deferred emails; one deferred twice still counts once.
		for id in &delivered[..5] {
			event(&pool, id, "deferred", ago(47)).await;
		}
		event(&pool, &delivered[0], "deferred", ago(46)).await;
		event(&pool, &delivered[0], "delivered", ago(45)).await;
		sqlx::query(
			"INSERT INTO org_sending_block (id, organization_id, domain_id, reason, blocked_at, expires_at)
			VALUES ('blk_' || $1, $1, $2, 'bounce_rate', $3, now() + interval '1 day')",
		)
		.bind(&a)
		.bind(&a_dom)
		.bind(ago(24))
		.execute(&pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO organization_plan (id, organization_id, plan_id) VALUES ('opl_' || $1, $1, 'startup')",
		)
		.bind(&a)
		.execute(&pool)
		.await
		.unwrap();
		sqlx::query(
			"INSERT INTO organization_subscription (id, organization_id, plan_id, status, current_period_end)
			VALUES ('osb_' || $1, $1, 'startup', 'active', now() + interval '30 days')",
		)
		.bind(&a)
		.execute(&pool)
		.await
		.unwrap();
		let a_credits = credits_row(&pool, &a).await;
		ledger(&pool, &a, &a_credits, "email_sent", -134, None, ago(48)).await;
		ledger(&pool, &a, &a_credits, "credit_purchased", 5000, Some("order_1"), ago(24)).await;
		// A plan quota: `credit_purchased` without an order, not a purchase.
		ledger(&pool, &a, &a_credits, "credit_purchased", 6000, None, ago(49)).await;

		// B: created in the previous range, unverified, a suspect; 50 sends
		// then, and three stuck pending emails now (one outcome unknown).
		let b = fx.new_org("b").await;
		set_created(&pool, "organization", &b, ago(24 * 10)).await;
		sqlx::query("UPDATE organization SET is_suspect = true WHERE id = $1")
			.bind(&b)
			.execute(&pool)
			.await
			.unwrap();
		let b_dom = domain(&fx, &b, &older, false).await;
		emails(&fx, &b, &b_dom, "b_old", 50, "delivered", None, ago(24 * 9)).await;
		emails(&fx, &b, &b_dom, "b_pending", 2, "pending", None, ago(1)).await;
		let unknown = Some("outcome_unknown: KumoMTA outcome unknown");
		emails(&fx, &b, &b_dom, "b_unknown", 1, "pending", unknown, ago(1)).await;

		// C: created in the previous range, verified, sent within 2h, over
		// the bounce threshold then (10 / 100).
		let c = fx.new_org("c").await;
		set_created(&pool, "organization", &c, ago(24 * 8)).await;
		let c_dom = domain(&fx, &c, &older, true).await;
		let c_at = ago(24 * 8 - 2);
		emails(&fx, &c, &c_dom, "c_ok", 90, "delivered", None, c_at).await;
		emails(&fx, &c, &c_dom, "c_bounce", 10, "bounced", None, c_at).await;
		let c_credits = credits_row(&pool, &c).await;
		ledger(&pool, &c, &c_credits, "email_sent", -150, None, c_at).await;

		let m = load_metrics(&pool, AnalyticsRange::Days7, n).await.unwrap();
		let pair = |current, previous| CountPair { current, previous };

		let d = &m.deliverability;
		assert_eq!(d.sent, pair(137, 150));
		assert_eq!(d.delivered, pair(120, 140));
		assert_eq!(d.bounced, pair(10, 10));
		assert_eq!(d.complained, pair(1, 0));
		assert_eq!(d.failed, pair(3, 0));
		assert_eq!(d.deferred, pair(5, 0));
		assert_eq!(d.bounce_rate.current, 10.0 / 137.0);
		assert_eq!(d.bounce_rate.previous, 10.0 / 150.0);
		assert_eq!(d.deferral_rate.previous, 0.0);
		assert_eq!(d.health.failed_injects_last_hour, 3);
		assert_eq!(d.health.failed_injects_today, 3);
		assert_eq!(d.health.stuck_pending, 3);
		assert!(d.health.outcome_unknown_pending >= 1);

		let abuse = &m.abuse;
		assert_eq!(abuse.flagged_orgs, pair(1, 1));
		assert_eq!(abuse.flagged_orgs_top.len(), 1);
		let top = &abuse.flagged_orgs_top[0];
		assert_eq!(top.organization_id, a);
		assert_eq!(top.name, a);
		assert_eq!(top.sent, 134);
		assert!((top.bounce_rate - 10.0 / 134.0).abs() < 1e-12);
		assert!((top.complaint_rate - 1.0 / 134.0).abs() < 1e-12);
		assert_eq!(abuse.sending_pauses, pair(1, 0));
		assert!(abuse.auto_paused_senders >= 1);
		assert!(abuse.blocked_domains >= 1);
		assert!(abuse.open_suspects.organizations >= 1);
		assert_eq!(
			abuse.open_suspects.total,
			abuse.open_suspects.users + abuse.open_suspects.organizations
		);

		let g = &m.growth;
		assert_eq!(g.signups, pair(1, 1));
		assert_eq!(g.new_orgs, pair(1, 2));
		assert_eq!(g.activation.domain_verified.current, 1.0);
		assert_eq!(g.activation.domain_verified.previous, 0.5);
		assert_eq!(g.activation.first_send_within_24h.current, 1.0);
		assert_eq!(g.activation.first_send_within_24h.previous, 0.5);
		assert_eq!(g.active_senders, pair(2, 2));

		let b = &m.billing;
		assert_eq!(b.credits_used, pair(134, 150));
		assert_eq!(b.prepaid_credits_purchased, pair(5000, 0));
		assert!(b.paying_orgs >= 1);
		assert!(b.plan_mix.startup >= 1);

		assert_eq!(m.to, "2001-06-15T12:00:00.000Z");
		assert_eq!(m.from, "2001-06-08T12:00:00.000Z");
		assert_eq!(m.previous_from, "2001-06-01T12:00:00.000Z");
	})
	.await;
}
