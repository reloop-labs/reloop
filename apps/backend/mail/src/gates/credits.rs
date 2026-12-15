//! `lib/credits-gate.ts`: peek (fail fast), reserve under a row lock, and
//! refund, mapping denials to `payment_overdue` / `daily_quota_exceeded` /
//! `quota_exceeded`. The quota logic is
//! `reloop_send::reserve_send_credits` (`@reloop/db/reserve-send-credits`).

use reloop_send::reserve_send_credits::{
	DenyReason, ReserveDecision, ReserveDenied, peek_send_credits, refund_send_credits,
	reserve_send_credits,
};
use reloop_service::ApiError;
use sqlx::PgPool;

use crate::errors::{self, SendResult};

/// `CreditReservation` (what a refund needs); `from_prepaid` is
/// `prepaidCharged` on `email.sent`.
pub use reloop_send::reserve_send_credits::CreditReservation;

/// `throwQuotaError`.
fn quota_error(denied: &ReserveDenied, recipient_count: i64) -> ApiError {
	if denied.reason == DenyReason::Payment {
		return errors::payment_overdue();
	}
	if denied.reason == DenyReason::Daily
		&& let Some(limit) = denied.daily_limit
	{
		return errors::daily_quota_exceeded(denied.daily_used, limit, recipient_count);
	}
	errors::quota_exceeded(denied.remaining, recipient_count, denied.monthly_credits)
}

/// `assertHasCreditsFor` (and `assertHasCredits` with the body's count):
/// fail-fast peek, returns `creditsRemaining`. Concurrent senders can still
/// all pass this; callers must [`reserve_credits_for_send`] before creating
/// logs or calling KumoMTA.
pub async fn assert_has_credits_for(
	db: &PgPool,
	organization_id: &str,
	recipient_count: i64,
) -> SendResult<i64> {
	match peek_send_credits(db, organization_id, recipient_count, None).await? {
		ReserveDecision::Accepted(accepted) => Ok(accepted.remaining),
		ReserveDecision::Denied(denied) => Err(quota_error(&denied, recipient_count).into()),
	}
}

/// `reserveCreditsForSend`: `None` when there is nothing to reserve.
pub async fn reserve_credits_for_send(
	db: &PgPool,
	organization_id: &str,
	recipient_count: i64,
) -> SendResult<Option<CreditReservation>> {
	if recipient_count <= 0 {
		return Ok(None);
	}
	match reserve_send_credits(db, organization_id, recipient_count, None).await? {
		(ReserveDecision::Accepted(_), reservation) => Ok(reservation),
		(ReserveDecision::Denied(denied), _) => Err(quota_error(&denied, recipient_count).into()),
	}
}

/// `refundCreditsForFailedSend`.
pub async fn refund_credits_for_failed_send(
	db: &PgPool,
	reservation: Option<&CreditReservation>,
) -> anyhow::Result<()> {
	let Some(reservation) = reservation else {
		return Ok(());
	};
	refund_send_credits(db, reservation, None).await
}

#[cfg(test)]
mod tests {
	use super::*;

	fn denied(reason: DenyReason, daily_limit: Option<i64>) -> ReserveDenied {
		ReserveDenied {
			reason,
			remaining: 4,
			monthly_credits: 3000,
			daily_used: 99,
			daily_limit,
		}
	}

	#[test]
	fn denials_map_to_the_ts_errors() {
		let payment = quota_error(&denied(DenyReason::Payment, Some(100)), 2);
		assert_eq!(payment.status.as_u16(), 402);
		assert_eq!(payment.body.message, "Payment overdue");

		let daily = quota_error(&denied(DenyReason::Daily, Some(100)), 2);
		assert_eq!(daily.body.message, "Daily email limit reached");
		assert_eq!(
			daily.body.why.as_deref(),
			Some("This send needs 2 emails, but you have already sent 99 of 100 today")
		);

		// A daily denial without a limit falls through to the monthly error.
		let monthly = quota_error(&denied(DenyReason::Daily, None), 5);
		assert_eq!(monthly.body.message, "Email quota exceeded");
		assert_eq!(
			monthly.body.why.as_deref(),
			Some("This send needs 5 credits, but only 4 remain of 3000 this period")
		);
	}
}
