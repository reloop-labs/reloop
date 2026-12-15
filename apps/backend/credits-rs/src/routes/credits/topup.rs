//! `POST /v1/topup`.
//!
//! Fixes relative to the TS:
//! - `amount` must be a whole number from 1 to 2,147,483,647 that also fits
//!   the balance column once added (the TS accepted `1.5`, which failed in
//!   the database as a 500);
//! - the ledger's `balance_after` is the balance the `UPDATE` stored, on a
//!   locked row (the TS added to a read taken earlier, so a concurrent
//!   charge made it wrong);
//! - an unknown organization is a 404 `credits_not_found` instead of a 500
//!   from the foreign key.

use axum::{Json, body::Bytes, extract::State};
use reloop_service::{
	ApiResult,
	auth::AuthAdmin,
	org_plan::{LedgerEntry, LedgerEntryType, insert_ledger_entry},
};
use serde_json::json;

use crate::models::credits::{TopupBody, TopupResponse};
use crate::{db::credits as db, errors, org_billing::lock_org_billing, state::AppState, validate};

const DEFAULT_REASON: &str = "Manual top-up";

/// Manual credit top-up (admin)
///
/// Manually credit or top-up an organization's balance. Requires platform admin privileges.
#[utoipa::path(
	post,
	path = "/v1/topup",
	tag = "Credits",
	operation_id = "postApiCreditsV1Topup",
	request_body = crate::models::credits::TopupBody,
	responses(
		(status = 200, body = TopupResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("cookieAuth" = []))
)]
pub async fn topup(
	State(state): State<AppState>,
	AuthAdmin(ctx): AuthAdmin,
	body: Bytes,
) -> ApiResult<Json<TopupResponse>> {
	let body: TopupBody = validate::json_body(&body)?;
	let amount = topup_amount(&body.amount)
		.ok_or_else(|| errors::invalid_amount(&body.amount.to_string()))?;
	let organization_id = body.organization_id.as_str();
	let reason = body
		.reason
		.as_deref()
		.filter(|r| !r.is_empty())
		.unwrap_or(DEFAULT_REASON);

	let result = async {
		let mut tx = state.db.begin().await?;
		if !crate::db::organization_exists(&mut tx, organization_id).await? {
			return Ok(Err(errors::credits_not_found(organization_id)));
		}
		let billing = lock_org_billing(&mut tx, organization_id).await?;
		if billing
			.credits
			.credits_remaining
			.checked_add(amount)
			.is_none()
		{
			return Ok(Err(errors::invalid_amount(&body.amount.to_string())));
		}
		let balance = db::add_credits_remaining(&mut tx, &billing.credits.id, amount).await?;
		insert_ledger_entry(
			&mut tx,
			&LedgerEntry {
				organization_id,
				organization_credits_id: &billing.credits.id,
				entry_type: LedgerEntryType::ManualAdjustment,
				delta: amount,
				balance_after: balance,
				reason: Some(reason),
				reference_id: None,
			},
		)
		.await?;
		db::insert_admin_audit(
			&mut tx,
			&ctx.user_id,
			"credits.topup",
			organization_id,
			&json!({ "amount": amount, "reason": reason }),
		)
		.await?;
		tx.commit().await?;
		anyhow::Ok(Ok(()))
	}
	.await;
	match result {
		Ok(Ok(())) => Ok(Json(TopupResponse { success: true })),
		Ok(Err(error)) => Err(error),
		Err(error) => Err(errors::topup_failed(organization_id, format!("{error:#}"))),
	}
}

/// A top-up amount: a whole number from 1 to `i32::MAX`.
pub fn topup_amount(amount: &serde_json::Number) -> Option<i32> {
	validate::integer(amount)
		.filter(|n| *n > 0)
		.and_then(|n| i32::try_from(n).ok())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn n(s: &str) -> serde_json::Number {
		serde_json::from_str(s).unwrap()
	}

	#[test]
	fn amounts_are_positive_whole_numbers() {
		assert_eq!(topup_amount(&n("500")), Some(500));
		assert_eq!(topup_amount(&n("500.0")), Some(500));
		assert_eq!(topup_amount(&n("0")), None);
		assert_eq!(topup_amount(&n("-5")), None);
		assert_eq!(topup_amount(&n("1.5")), None);
		assert_eq!(topup_amount(&n("2147483648")), None);
	}

	#[test]
	fn invalid_amounts_echo_what_was_sent() {
		let e = errors::invalid_amount(&n("1.5").to_string());
		assert_eq!(e.status.as_u16(), 400);
		assert_eq!(
			e.body.why.as_deref(),
			Some("The specified top-up amount 1.5 is invalid (must be a positive number).")
		);
	}
}
