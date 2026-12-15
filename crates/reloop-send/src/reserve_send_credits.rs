//! `@reloop/db/reserve-send-credits`, the send parts: `pastDueGraceDays`,
//! `isPastDueBeyondGrace`, `applyCreditReservation`, `CreditSnapshot`,
//! `ReserveDecision`, `CreditReservation`, `peekSendCredits`,
//! `reserveSendCredits` and `refundSendCredits` (with the private
//! `ensureActiveCredits`, `loadPlanDailyEmailLimit`, `paymentDenial` and
//! `snapshotFromRow`). Monthly and daily quota are reserved under a row
//! lock (`SELECT … FOR UPDATE`).
//!
//! `utcDayStart` and `usablePrepaidCredits` are
//! `reloop_service::billing::{utc_day_start, usable_prepaid_credits}`; period
//! math is `reloop_service::billing`, the credit rows
//! `reloop_service::org_plan`. The receive side (`applyReceiveCharge`,
//! `chargeReceiveCredits`) is not part of the send path.
//!
//! Counts are `i64` here (JS numbers); the `integer` columns are written back
//! as they were in TS (Postgres rejects an out-of-range value either way).

use anyhow::Context;
use chrono::NaiveDateTime;
use reloop_service::{
	billing::{self, add_months_utc, advance_period, is_self_hosted, utc_day_start},
	org_plan::{
		self, CREDITS_COLUMNS, ClosePeriod, LedgerEntry, LedgerEntryType, OrgCreditsRow,
		insert_ledger_entry,
	},
	pricing::PlanId,
};
use sqlx::{PgConnection, PgPool};

/// `DEFAULT_MONTHLY_CREDITS`.
pub const DEFAULT_MONTHLY_CREDITS: i64 = 6000;
/// `DEFAULT_DAILY_EMAIL_LIMIT`: an org without a plan row.
pub const DEFAULT_DAILY_EMAIL_LIMIT: i64 = 200;
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

/// JS `Number(raw)` for an env var: `NaN` when unset, `0` when blank.
fn js_number(raw: Option<&str>) -> f64 {
	let Some(raw) = raw else {
		return f64::NAN;
	};
	let text = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
	if text.is_empty() {
		return 0.0;
	}
	let radix = |prefix: &str, radix: u32| {
		text.strip_prefix(prefix)
			.or_else(|| text.strip_prefix(&prefix.to_uppercase()))
			.map(|digits| {
				u64::from_str_radix(digits, radix)
					.map(|n| n as f64)
					.unwrap_or(f64::NAN)
			})
	};
	if let Some(n) = radix("0x", 16)
		.or_else(|| radix("0o", 8))
		.or_else(|| radix("0b", 2))
	{
		return n;
	}
	match text {
		"Infinity" | "+Infinity" => f64::INFINITY,
		"-Infinity" => f64::NEG_INFINITY,
		_ if text
			.bytes()
			.all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) =>
		{
			text.parse().unwrap_or(f64::NAN)
		}
		_ => f64::NAN,
	}
}

/// `pastDueGraceDays`: days a past_due org may keep sending while Polar
/// retries the payment (`PAST_DUE_GRACE_DAYS`, default 7).
pub fn past_due_grace_days() -> f64 {
	let raw = js_number(std::env::var("PAST_DUE_GRACE_DAYS").ok().as_deref());
	if raw.is_finite() && raw >= 0.0 {
		raw
	} else {
		7.0
	}
}

/// `isPastDueBeyondGrace`: true once a past_due subscription has used up its
/// grace period. `grace_days` `None` reads [`past_due_grace_days`].
pub fn is_past_due_beyond_grace(
	status: &str,
	past_due_since: Option<NaiveDateTime>,
	now: NaiveDateTime,
	grace_days: Option<f64>,
) -> bool {
	if status != "past_due" {
		return false;
	}
	let since = past_due_since.unwrap_or(now);
	let grace_days = grace_days.unwrap_or_else(past_due_grace_days);
	((now - since).num_milliseconds() as f64) > grace_days * DAY_MS
}

/// `CreditSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditSnapshot {
	pub credits_remaining: i64,
	pub credits_used: i64,
	pub monthly_credits: i64,
	pub current_period_end: NaiveDateTime,
	pub daily_emails_used: i64,
	pub daily_window_start: NaiveDateTime,
	/// Unexpired pay-as-you-go balance, spent once the monthly pool is empty.
	pub prepaid_remaining: Option<i64>,
}

/// `ReserveDenied["reason"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
	Monthly,
	Daily,
	Payment,
}

impl DenyReason {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Monthly => "monthly",
			Self::Daily => "daily",
			Self::Payment => "payment",
		}
	}
}

/// `ReserveDenied`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveDenied {
	pub reason: DenyReason,
	pub remaining: i64,
	pub monthly_credits: i64,
	pub daily_used: i64,
	pub daily_limit: Option<i64>,
}

/// `ReserveAccepted`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReserveAccepted {
	/// Monthly plus prepaid credits left after this send.
	pub remaining: i64,
	/// Part of this send paid from the prepaid balance.
	pub from_prepaid: i64,
	pub monthly_credits: i64,
	pub daily_used: i64,
	pub daily_limit: Option<i64>,
	pub daily_window_start: NaiveDateTime,
	pub next: CreditSnapshot,
}

/// `ReserveDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReserveDecision {
	Accepted(ReserveAccepted),
	Denied(ReserveDenied),
}

impl ReserveDecision {
	/// `decision.ok`.
	pub fn ok(&self) -> bool {
		matches!(self, Self::Accepted(_))
	}

	/// `decision.remaining`.
	pub fn remaining(&self) -> i64 {
		match self {
			Self::Accepted(a) => a.remaining,
			Self::Denied(d) => d.remaining,
		}
	}
}

/// `applyCreditReservation`: whether a send of `recipient_count` emails fits
/// monthly remaining (plus any prepaid credits) and the plan daily cap. The
/// monthly pool is spent first, then prepaid. Pure: callers persist `next`
/// under a row lock.
pub fn apply_credit_reservation(
	credits: &CreditSnapshot,
	daily_email_limit: Option<i64>,
	recipient_count: i64,
	now: NaiveDateTime,
	unlimited: bool,
) -> ReserveDecision {
	let n = recipient_count;
	let today = utc_day_start(now);
	let rolls_daily = credits.daily_window_start < today;
	let daily_used_before = if rolls_daily {
		0
	} else {
		credits.daily_emails_used
	};
	let daily_used_after = daily_used_before + n;
	let daily_window_start = if rolls_daily {
		today
	} else {
		credits.daily_window_start
	};
	let daily_limit = daily_email_limit;
	let prepaid = credits.prepaid_remaining.unwrap_or(0).max(0);
	let available = credits.credits_remaining.max(0) + prepaid;

	if n <= 0 {
		return ReserveDecision::Accepted(ReserveAccepted {
			remaining: available,
			from_prepaid: 0,
			monthly_credits: credits.monthly_credits,
			daily_used: daily_used_before,
			daily_limit,
			daily_window_start,
			next: CreditSnapshot {
				daily_emails_used: daily_used_before,
				daily_window_start,
				..credits.clone()
			},
		});
	}

	if !unlimited && available < n {
		return ReserveDecision::Denied(ReserveDenied {
			reason: DenyReason::Monthly,
			remaining: available,
			monthly_credits: credits.monthly_credits,
			daily_used: daily_used_before,
			daily_limit,
		});
	}

	if !unlimited && daily_limit.is_some_and(|limit| daily_used_after > limit) {
		return ReserveDecision::Denied(ReserveDenied {
			reason: DenyReason::Daily,
			remaining: available,
			monthly_credits: credits.monthly_credits,
			daily_used: daily_used_before,
			daily_limit,
		});
	}

	let from_monthly = if unlimited {
		0
	} else {
		n.min(credits.credits_remaining.max(0))
	};
	let from_prepaid = if unlimited { 0 } else { n - from_monthly };
	let monthly_remaining = credits.credits_remaining - from_monthly;
	let prepaid_remaining = prepaid - from_prepaid;
	ReserveDecision::Accepted(ReserveAccepted {
		remaining: monthly_remaining.max(0) + prepaid_remaining,
		from_prepaid,
		monthly_credits: credits.monthly_credits,
		daily_used: daily_used_after,
		daily_limit,
		daily_window_start,
		next: CreditSnapshot {
			credits_remaining: monthly_remaining,
			credits_used: credits.credits_used + n,
			monthly_credits: credits.monthly_credits,
			current_period_end: credits.current_period_end,
			daily_emails_used: daily_used_after,
			daily_window_start,
			prepaid_remaining: Some(prepaid_remaining),
		},
	})
}

/// `CreditReservation`: what a refund needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreditReservation {
	pub organization_id: String,
	pub organization_credits_id: String,
	pub recipient_count: i64,
	/// Part of the reservation taken from prepaid credits (refunded there);
	/// `prepaidCharged` on `email.sent`.
	pub from_prepaid: i64,
	pub daily_window_start: NaiveDateTime,
	pub remaining: i64,
	pub monthly_credits: i64,
	pub daily_used: i64,
	pub daily_limit: Option<i64>,
}

async fn find_active_credits(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<OrgCreditsRow>> {
	sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits \
		 WHERE organization_id = $1 AND status = 'active' LIMIT 1"
	))
	.bind(organization_id)
	.fetch_optional(conn)
	.await
}

/// `ensureActiveCredits`: the org's active credits row, provisioning the
/// default quota or rolling an ended period over.
async fn ensure_active_credits(
	conn: &mut PgConnection,
	organization_id: &str,
	now: NaiveDateTime,
) -> anyhow::Result<OrgCreditsRow> {
	let Some(active) = find_active_credits(conn, organization_id).await? else {
		let period_end = add_months_utc(now, 1);
		let created: Option<OrgCreditsRow> = sqlx::query_as(&format!(
			"INSERT INTO organization_credits (id, organization_id, credits_used, \
			 credits_remaining, monthly_credits, daily_emails_used, daily_window_start, \
			 current_period_start, current_period_end, status, created_at, updated_at) \
			 VALUES ($1, $2, 0, $3, $3, 0, $4, $5, $6, 'active', $7, $7) \
			 ON CONFLICT DO NOTHING RETURNING {CREDITS_COLUMNS}"
		))
		.bind(format!("ocr_{}", create_id()))
		.bind(organization_id)
		.bind(DEFAULT_MONTHLY_CREDITS as i32)
		.bind(utc_day_start(now))
		.bind(now)
		.bind(period_end)
		.bind(billing::now_millis())
		.fetch_optional(&mut *conn)
		.await?;

		let Some(created) = created else {
			return find_active_credits(conn, organization_id)
				.await?
				.context("Failed to retrieve organization credits after provision");
		};

		insert_ledger_entry(
			conn,
			&LedgerEntry {
				organization_id,
				organization_credits_id: &created.id,
				entry_type: LedgerEntryType::CreditPurchased,
				delta: DEFAULT_MONTHLY_CREDITS as i32,
				balance_after: DEFAULT_MONTHLY_CREDITS as i32,
				reason: Some("Initial monthly credit quota"),
				reference_id: None,
			},
		)
		.await?;
		return Ok(created);
	};

	if now >= active.current_period_end {
		// Advance from the period's own anchor (no drift), in UTC.
		let (period_start, period_end) =
			advance_period(active.current_period_start, active.current_period_end, now);

		let updated: Option<OrgCreditsRow> = sqlx::query_as(&format!(
			"UPDATE organization_credits SET credits_used = 0, credits_remaining = $2, \
			 current_period_start = $3, current_period_end = $4, updated_at = $5 \
			 WHERE id = $1 AND current_period_end <= $5 RETURNING {CREDITS_COLUMNS}"
		))
		.bind(&active.id)
		.bind(active.monthly_credits)
		.bind(period_start)
		.bind(period_end)
		.bind(now)
		.fetch_optional(&mut *conn)
		.await?;

		let Some(updated) = updated else {
			return find_active_credits(conn, organization_id)
				.await?
				.context("Failed to reset credits for expired period");
		};

		// Record the closed period before its usage is gone (same as the
		// billing-path reset); unique on (org, period_start) so it's idempotent.
		let plan_id: Option<String> = sqlx::query_scalar(
			"SELECT plan_id::text FROM organization_plan WHERE organization_id = $1 LIMIT 1",
		)
		.bind(organization_id)
		.fetch_optional(&mut *conn)
		.await?;
		let plan_id = plan_id
			.as_deref()
			.and_then(PlanId::parse)
			.unwrap_or(PlanId::Free);
		org_plan::close_billing_period(
			conn,
			&ClosePeriod {
				organization_id,
				period_start: active.current_period_start,
				period_end: active.current_period_end,
				plan_id,
				included_emails: active.monthly_credits,
				emails_used: active.credits_used,
				polar_order_id: None,
			},
		)
		.await?;

		// Free (non-Polar) orgs: keep the subscription row's period in step.
		// Polar-backed periods are owned by the subscription webhooks.
		sqlx::query(
			"UPDATE organization_subscription SET current_period_start = $2, \
			 current_period_end = $3, updated_at = $4 \
			 WHERE organization_id = $1 AND polar_subscription_id IS NULL",
		)
		.bind(organization_id)
		.bind(period_start)
		.bind(period_end)
		.bind(now)
		.execute(&mut *conn)
		.await?;

		insert_ledger_entry(
			conn,
			&LedgerEntry {
				organization_id,
				organization_credits_id: &active.id,
				entry_type: LedgerEntryType::PeriodReset,
				delta: active.monthly_credits,
				balance_after: active.monthly_credits,
				reason: Some("Monthly credit reset (non-rollable)"),
				reference_id: None,
			},
		)
		.await?;
		return Ok(updated);
	}

	Ok(active)
}

/// `createId()` (`@paralleldrive/cuid2`) as drizzle's `$defaultFn` used it:
/// 24 characters, a lowercase letter then base36. reloop-send has no
/// `cuid2` dependency, so the id is built from 128 random bits hashed with
/// the time (same shape and alphabet; ids are only compared for equality).
pub(crate) fn create_id() -> String {
	use sha2::{Digest, Sha256};
	const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
	let entropy: [u8; 16] = rand::random();
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map(|d| d.as_nanos())
		.unwrap_or_default();
	let digest = Sha256::new()
		.chain_update(entropy)
		.chain_update(nanos.to_le_bytes())
		.finalize();
	let mut id = String::with_capacity(24);
	id.push((b'a' + rand::random::<u8>() % 26) as char);
	for byte in digest.iter().take(23) {
		id.push(BASE36[usize::from(*byte) % 36] as char);
	}
	id
}

/// `loadPlanDailyEmailLimit`: the plan's daily cap; an org without a plan
/// row gets [`DEFAULT_DAILY_EMAIL_LIMIT`].
async fn load_plan_daily_email_limit(
	conn: &mut PgConnection,
	organization_id: &str,
) -> sqlx::Result<Option<i64>> {
	let row: Option<Option<i32>> = sqlx::query_scalar(
		"SELECT daily_email_limit FROM organization_plan WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await?;
	Ok(match row {
		None => Some(DEFAULT_DAILY_EMAIL_LIMIT),
		Some(limit) => limit.map(i64::from),
	})
}

/// `paymentDenial`: deny sends once a past_due subscription is beyond its
/// grace period.
async fn payment_denial(
	conn: &mut PgConnection,
	organization_id: &str,
	now: NaiveDateTime,
	credits: &OrgCreditsRow,
	daily_limit: Option<i64>,
) -> sqlx::Result<Option<ReserveDenied>> {
	let subscription: Option<(String, Option<NaiveDateTime>)> = sqlx::query_as(
		"SELECT status::text, past_due_since FROM organization_subscription \
		 WHERE organization_id = $1 LIMIT 1",
	)
	.bind(organization_id)
	.fetch_optional(conn)
	.await?;
	let Some((status, past_due_since)) = subscription else {
		return Ok(None);
	};
	if !is_past_due_beyond_grace(&status, past_due_since, now, None) {
		return Ok(None);
	}
	Ok(Some(ReserveDenied {
		reason: DenyReason::Payment,
		remaining: credits.credits_remaining.into(),
		monthly_credits: credits.monthly_credits.into(),
		daily_used: credits.daily_emails_used.into(),
		daily_limit,
	}))
}

/// `snapshotFromRow`.
pub fn snapshot_from_row(row: &OrgCreditsRow, now: NaiveDateTime) -> CreditSnapshot {
	CreditSnapshot {
		credits_remaining: row.credits_remaining.into(),
		credits_used: row.credits_used.into(),
		monthly_credits: row.monthly_credits.into(),
		current_period_end: row.current_period_end,
		daily_emails_used: row.daily_emails_used.into(),
		daily_window_start: row.daily_window_start,
		prepaid_remaining: Some(row.usable_prepaid(now).into()),
	}
}

/// `peekSendCredits`: read-only quota peek. Concurrent senders can still all
/// pass this; callers must [`reserve_send_credits`] before inject.
pub async fn peek_send_credits(
	db: &PgPool,
	organization_id: &str,
	recipient_count: i64,
	now: Option<NaiveDateTime>,
) -> anyhow::Result<ReserveDecision> {
	let now = now.unwrap_or_else(billing::now_millis);
	let mut conn = db.acquire().await?;
	let credits = ensure_active_credits(&mut conn, organization_id, now).await?;
	let unlimited = is_self_hosted();
	let daily_email_limit = if unlimited {
		None
	} else {
		load_plan_daily_email_limit(&mut conn, organization_id).await?
	};
	if !unlimited
		&& let Some(denied) =
			payment_denial(&mut conn, organization_id, now, &credits, daily_email_limit).await?
	{
		return Ok(ReserveDecision::Denied(denied));
	}
	Ok(apply_credit_reservation(
		&snapshot_from_row(&credits, now),
		daily_email_limit,
		recipient_count,
		now,
		unlimited,
	))
}

/// `reserveSendCredits`: atomically reserves `recipient_count` against
/// monthly remaining and the plan daily cap, serialized per org by
/// `SELECT … FOR UPDATE`. The reservation is `Some` exactly when the
/// decision is accepted and `recipient_count > 0`.
pub async fn reserve_send_credits(
	db: &PgPool,
	organization_id: &str,
	recipient_count: i64,
	now: Option<NaiveDateTime>,
) -> anyhow::Result<(ReserveDecision, Option<CreditReservation>)> {
	let now = now.unwrap_or_else(billing::now_millis);

	anyhow::ensure!(
		!organization_id.is_empty(),
		"organizationId is required for credit checks"
	);

	if recipient_count <= 0 {
		let today = utc_day_start(now);
		return Ok((
			ReserveDecision::Accepted(ReserveAccepted {
				remaining: 0,
				from_prepaid: 0,
				monthly_credits: DEFAULT_MONTHLY_CREDITS,
				daily_used: 0,
				daily_limit: None,
				daily_window_start: today,
				next: CreditSnapshot {
					credits_remaining: 0,
					credits_used: 0,
					monthly_credits: DEFAULT_MONTHLY_CREDITS,
					current_period_end: now,
					daily_emails_used: 0,
					daily_window_start: today,
					prepaid_remaining: None,
				},
			}),
			None,
		));
	}

	let mut tx = db.begin().await?;
	ensure_active_credits(&mut tx, organization_id, now).await?;

	let locked: OrgCreditsRow = sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits \
		 WHERE organization_id = $1 AND status = 'active' FOR UPDATE"
	))
	.bind(organization_id)
	.fetch_optional(&mut *tx)
	.await?
	.context("Failed to lock organization credits for reservation")?;

	let unlimited = is_self_hosted();
	let daily_email_limit = if unlimited {
		None
	} else {
		load_plan_daily_email_limit(&mut tx, organization_id).await?
	};
	if !unlimited
		&& let Some(denied) =
			payment_denial(&mut tx, organization_id, now, &locked, daily_email_limit).await?
	{
		tx.commit().await?;
		return Ok((ReserveDecision::Denied(denied), None));
	}
	let decision = apply_credit_reservation(
		&snapshot_from_row(&locked, now),
		daily_email_limit,
		recipient_count,
		now,
		unlimited,
	);

	let ReserveDecision::Accepted(accepted) = decision else {
		tx.commit().await?;
		return Ok((decision, None));
	};

	// `recipientCount > 0` always holds here.
	let prepaid_after = (accepted.from_prepaid > 0)
		.then(|| i64::from(locked.prepaid_credits) - accepted.from_prepaid);
	sqlx::query(
		"UPDATE organization_credits SET credits_used = $2, credits_remaining = $3, \
		 prepaid_credits = COALESCE($4, prepaid_credits), daily_emails_used = $5, \
		 daily_window_start = $6, updated_at = $7 WHERE id = $1",
	)
	.bind(&locked.id)
	.bind(accepted.next.credits_used)
	.bind(accepted.next.credits_remaining)
	.bind(prepaid_after)
	.bind(accepted.next.daily_emails_used)
	.bind(accepted.next.daily_window_start)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	tx.commit().await?;

	let reservation = CreditReservation {
		organization_id: organization_id.to_string(),
		organization_credits_id: locked.id.clone(),
		recipient_count,
		from_prepaid: accepted.from_prepaid,
		daily_window_start: accepted.daily_window_start,
		remaining: accepted.remaining,
		monthly_credits: accepted.monthly_credits,
		daily_used: accepted.daily_used,
		daily_limit: accepted.daily_limit,
	};
	Ok((ReserveDecision::Accepted(accepted), Some(reservation)))
}

/// `refundSendCredits`: undoes a reservation when inject or log creation
/// fails after reserve.
pub async fn refund_send_credits(
	db: &PgPool,
	reservation: &CreditReservation,
	now: Option<NaiveDateTime>,
) -> anyhow::Result<()> {
	if reservation.recipient_count <= 0 {
		return Ok(());
	}
	let now = now.unwrap_or_else(billing::now_millis);
	let today = utc_day_start(now);
	let n = reservation.recipient_count;

	let mut tx = db.begin().await?;
	let row: Option<OrgCreditsRow> = sqlx::query_as(&format!(
		"SELECT {CREDITS_COLUMNS} FROM organization_credits WHERE id = $1 FOR UPDATE"
	))
	.bind(&reservation.organization_credits_id)
	.fetch_optional(&mut *tx)
	.await?;
	let Some(row) = row else {
		tx.commit().await?;
		return Ok(());
	};

	// Compare by UTC day: a provisioned window may start mid-day.
	let same_day = utc_day_start(row.daily_window_start) == today;
	let to_prepaid = n.min(reservation.from_prepaid.max(0));
	let credits_remaining = if !is_self_hosted() {
		i64::from(row.credits_remaining) + (n - to_prepaid)
	} else {
		row.credits_remaining.into()
	};
	let daily_emails_used = if same_day {
		(i64::from(row.daily_emails_used) - n).max(0)
	} else {
		row.daily_emails_used.into()
	};
	sqlx::query(
		"UPDATE organization_credits SET credits_used = $2, credits_remaining = $3, \
		 prepaid_credits = $4, daily_emails_used = $5, updated_at = $6 WHERE id = $1",
	)
	.bind(&reservation.organization_credits_id)
	.bind((i64::from(row.credits_used) - n).max(0))
	.bind(credits_remaining)
	.bind(i64::from(row.prepaid_credits) + to_prepaid)
	.bind(daily_emails_used)
	.bind(now)
	.execute(&mut *tx)
	.await?;
	tx.commit().await?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use chrono::DateTime;

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	fn now() -> NaiveDateTime {
		at("2026-09-16T10:00:00.000Z")
	}

	fn snapshot() -> CreditSnapshot {
		CreditSnapshot {
			credits_remaining: 3000,
			credits_used: 0,
			monthly_credits: 3000,
			current_period_end: at("2026-10-15T18:38:00.000Z"),
			daily_emails_used: 0,
			daily_window_start: utc_day_start(now()),
			prepaid_remaining: None,
		}
	}

	fn accepted(decision: ReserveDecision) -> ReserveAccepted {
		match decision {
			ReserveDecision::Accepted(a) => a,
			ReserveDecision::Denied(d) => panic!("denied: {d:?}"),
		}
	}

	fn denied(decision: ReserveDecision) -> ReserveDenied {
		match decision {
			ReserveDecision::Denied(d) => d,
			ReserveDecision::Accepted(a) => panic!("accepted: {a:?}"),
		}
	}

	#[test]
	fn unlimited_never_denies_and_leaves_remaining_untouched() {
		let credits = CreditSnapshot {
			credits_remaining: 0,
			..snapshot()
		};
		let decision = accepted(apply_credit_reservation(&credits, None, 500, now(), true));
		assert_eq!(decision.remaining, 0);
		assert_eq!(decision.next.credits_remaining, 0);
		assert_eq!(decision.next.credits_used, 500);
		assert_eq!(decision.next.daily_emails_used, 500);
	}

	#[test]
	fn daily_cap_of_100_blocks_the_101st_email_on_a_free_plan() {
		let mut credits = snapshot();
		let (mut ok, mut daily_denied) = (0, 0);
		for _ in 0..8000 {
			match apply_credit_reservation(&credits, Some(100), 1, now(), false) {
				ReserveDecision::Accepted(a) => {
					credits = a.next;
					ok += 1;
				}
				ReserveDecision::Denied(d) if d.reason == DenyReason::Daily => daily_denied += 1,
				ReserveDecision::Denied(_) => {}
			}
		}
		assert_eq!(ok, 100);
		assert_eq!(daily_denied, 7900);
		assert_eq!(credits.credits_used, 100);
		assert_eq!(credits.credits_remaining, 2900);
		assert_eq!(credits.daily_emails_used, 100);
	}

	#[test]
	fn monthly_cap_of_3000_binds_when_there_is_no_daily_limit() {
		let mut credits = snapshot();
		let (mut ok, mut monthly_denied) = (0, 0);
		for _ in 0..5000 {
			match apply_credit_reservation(&credits, None, 1, now(), false) {
				ReserveDecision::Accepted(a) => {
					credits = a.next;
					ok += 1;
				}
				ReserveDecision::Denied(d) if d.reason == DenyReason::Monthly => {
					monthly_denied += 1
				}
				ReserveDecision::Denied(_) => {}
			}
		}
		assert_eq!(ok, 3000);
		assert_eq!(monthly_denied, 2000);
		assert_eq!(credits.credits_remaining, 0);
	}

	#[test]
	fn a_multi_recipient_send_is_rejected_when_it_would_cross_the_daily_cap() {
		let credits = CreditSnapshot {
			daily_emails_used: 99,
			..snapshot()
		};
		let d = denied(apply_credit_reservation(
			&credits,
			Some(100),
			2,
			now(),
			false,
		));
		assert_eq!(d.reason, DenyReason::Daily);
		assert_eq!(d.daily_used, 99);
		assert_eq!(d.daily_limit, Some(100));
	}

	#[test]
	fn daily_usage_resets_at_the_next_utc_day() {
		let credits = CreditSnapshot {
			daily_emails_used: 100,
			daily_window_start: utc_day_start(at("2026-09-15T10:00:00.000Z")),
			..snapshot()
		};
		let a = accepted(apply_credit_reservation(
			&credits,
			Some(100),
			1,
			now(),
			false,
		));
		assert_eq!(a.daily_used, 1);
		assert_eq!(a.next.daily_emails_used, 1);
		assert_eq!(a.daily_window_start, utc_day_start(now()));
	}

	#[test]
	fn monthly_remaining_is_checked_before_the_daily_cap() {
		let credits = CreditSnapshot {
			credits_remaining: 0,
			credits_used: 3000,
			..snapshot()
		};
		let d = denied(apply_credit_reservation(
			&credits,
			Some(100),
			1,
			now(),
			false,
		));
		assert_eq!(d.reason, DenyReason::Monthly);
	}

	#[test]
	fn a_zero_recipient_send_is_accepted_without_drawing_credits() {
		let credits = CreditSnapshot {
			prepaid_remaining: Some(7),
			..snapshot()
		};
		let a = accepted(apply_credit_reservation(
			&credits,
			Some(100),
			0,
			now(),
			false,
		));
		assert_eq!(a.remaining, 3007);
		assert_eq!(a.from_prepaid, 0);
		assert_eq!(a.next, credits);
	}

	#[test]
	fn monthly_emails_are_spent_first_then_prepaid_credits() {
		let credits = CreditSnapshot {
			credits_remaining: 10,
			prepaid_remaining: Some(1000),
			..snapshot()
		};
		let a = accepted(apply_credit_reservation(&credits, None, 25, now(), false));
		assert_eq!(a.from_prepaid, 15);
		assert_eq!(a.next.credits_remaining, 0);
		assert_eq!(a.next.prepaid_remaining, Some(985));
		assert_eq!(a.remaining, 985);
	}

	#[test]
	fn prepaid_credits_let_a_send_through_once_the_monthly_pool_is_empty() {
		let credits = CreditSnapshot {
			credits_remaining: 0,
			credits_used: 3000,
			prepaid_remaining: Some(5),
			..snapshot()
		};
		let a = accepted(apply_credit_reservation(&credits, None, 5, now(), false));
		assert_eq!(a.from_prepaid, 5);
		assert_eq!(a.next.prepaid_remaining, Some(0));
	}

	#[test]
	fn a_send_larger_than_monthly_plus_prepaid_is_denied() {
		let credits = CreditSnapshot {
			credits_remaining: 2,
			prepaid_remaining: Some(3),
			..snapshot()
		};
		let d = denied(apply_credit_reservation(&credits, None, 6, now(), false));
		assert_eq!(d.reason, DenyReason::Monthly);
		assert_eq!(d.remaining, 5);
	}

	#[test]
	fn without_prepaid_credits_nothing_is_drawn_from_them() {
		let a = accepted(apply_credit_reservation(&snapshot(), None, 3, now(), false));
		assert_eq!(a.from_prepaid, 0);
	}

	#[test]
	fn past_due_grace() {
		let since = at("2026-09-01T00:00:00.000Z");
		assert!(!is_past_due_beyond_grace(
			"active",
			Some(since),
			now(),
			Some(7.0)
		));
		assert!(is_past_due_beyond_grace(
			"past_due",
			Some(since),
			now(),
			Some(7.0)
		));
		assert!(!is_past_due_beyond_grace(
			"past_due",
			Some(since),
			now(),
			Some(30.0)
		));
		// No `pastDueSince`: the grace period starts now.
		assert!(!is_past_due_beyond_grace(
			"past_due",
			None,
			now(),
			Some(0.0)
		));
	}

	#[test]
	fn grace_days_env_is_read_like_js_number() {
		assert!(js_number(None).is_nan());
		assert_eq!(js_number(Some("")), 0.0);
		assert_eq!(js_number(Some(" 3 ")), 3.0);
		assert_eq!(js_number(Some("1.5")), 1.5);
		assert_eq!(js_number(Some("0x10")), 16.0);
		assert!(js_number(Some("7d")).is_nan());
	}

	#[test]
	fn created_ids_look_like_cuid2() {
		let id = create_id();
		assert_eq!(id.len(), 24);
		assert!(id.as_bytes()[0].is_ascii_lowercase());
		assert!(
			id.bytes()
				.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
		);
		assert_ne!(id, create_id());
	}
}
