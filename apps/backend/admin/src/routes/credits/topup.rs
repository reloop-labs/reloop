//! `POST /v1/credits/topup`: a manual credit top-up.

use axum::{Json, extract::State};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthAdmin,
	billing::add_months_utc,
	error::ApiFieldError,
	pricing::{PlanId, get_plan_limits},
};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::{db, models::TopupBody};
use crate::{
	audit::{AdminAuditEntry, now_millis},
	errors,
	extract::JsonBody,
	models::SuccessResponse,
};

/// Largest single manual top-up. The credit columns are int4, so an
/// unbounded amount overflows; this also caps the blast radius of a typo.
pub const MAX_TOPUP_CREDITS: i64 = 100_000_000;

/// The reason when the admin gave none (or an empty one).
pub const DEFAULT_REASON: &str = "Manual top-up";

/// `amount` must be a whole number in 1..=[`MAX_TOPUP_CREDITS`]
/// (`t.Integer({ minimum: 1, maximum: 100_000_000 })`): 422 otherwise.
/// `1.0` counts as whole, as in JavaScript, and so does a numeric string
/// (`"100"`), which Elysia coerced.
pub fn validate_amount(amount: &serde_json::Value) -> ApiResult<i32> {
	let whole_f64 = |f: f64| {
		Some(f)
			.filter(|f| f.fract() == 0.0 && f.abs() < 1e15)
			.map(|f| f as i64)
	};
	let whole = match amount {
		serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().and_then(whole_f64)),
		serde_json::Value::String(s) => s
			.trim()
			.parse::<f64>()
			.ok()
			.filter(|f| f.is_finite())
			.and_then(whole_f64),
		_ => None,
	};
	match whole {
		Some(n) if (1..=MAX_TOPUP_CREDITS).contains(&n) => Ok(n as i32),
		_ => Err(ApiError::validation(
			"request body",
			vec![ApiFieldError {
				path: "/amount".into(),
				message: format!(
					"Amount {amount} must be a whole number between 1 and {MAX_TOPUP_CREDITS}"
				),
			}],
		)),
	}
}

/// `reason || "Manual top-up"`.
pub fn topup_reason(reason: Option<&str>) -> &str {
	reason.filter(|r| !r.is_empty()).unwrap_or(DEFAULT_REASON)
}

/// Manual credit top-up
///
/// Adds credits to an organization's active credits row (provisioning a
/// Free one if it has none), with a `manual_adjustment` ledger entry and a
/// `credits.topup` audit row in the same transaction. Platform admin only.
#[utoipa::path(
	post,
	path = "/v1/credits/topup",
	tag = "Admin",
	operation_id = "postApiAdminV1CreditsTopup",
	request_body = TopupBody,
	responses(
		(status = 200, body = SuccessResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn topup_credits(
	AuthAdmin(ctx): AuthAdmin,
	State(pool): State<PgPool>,
	JsonBody(body): JsonBody<TopupBody>,
) -> ApiResult<Json<SuccessResponse>> {
	let amount = validate_amount(&body.amount)?;
	topup(
		&pool,
		&ctx.user_id,
		&body.organization_id,
		amount,
		body.reason.as_deref(),
	)
	.await?;
	Ok(Json(SuccessResponse::OK))
}

/// `topupCreditsController` after validation.
pub async fn topup(
	pool: &PgPool,
	actor_user_id: &str,
	organization_id: &str,
	amount: i32,
	reason: Option<&str>,
) -> ApiResult<()> {
	if db::organization_name(pool, organization_id)
		.await
		.map_err(ApiError::internal)?
		.is_none()
	{
		return Err(errors::organization_not_found(organization_id));
	}
	let reason = topup_reason(reason);
	let now = now_millis();

	let mut tx = pool.begin().await.map_err(ApiError::internal)?;
	let credits_id = get_or_provision_credits(&mut tx, organization_id).await?;
	// The new balance comes from the UPDATE itself, so racing top-ups and
	// sends never write a stale balanceAfter.
	let balance = db::add_credits(&mut tx, &credits_id, amount, now)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| {
			ApiError::new(409, "Credits record changed")
				.why("The organization's active credits row disappeared during the top-up")
				.fix("Retry the top-up")
		})?;
	db::insert_manual_adjustment(
		&mut tx,
		organization_id,
		&credits_id,
		amount,
		balance,
		reason,
	)
	.await
	.map_err(ApiError::internal)?;
	AdminAuditEntry::new(actor_user_id, "credits.topup", "organization")
		.resource(organization_id)
		.organization(organization_id)
		.metadata(json!({ "amount": amount, "reason": reason }))
		.write(&mut *tx)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(())
}

/// The organization's active credits row, created on the Free allowance
/// when it has none. A concurrent provision wins the insert; this call then
/// reads the row it made.
async fn get_or_provision_credits(
	conn: &mut PgConnection,
	organization_id: &str,
) -> ApiResult<String> {
	if let Some(id) = db::active_credits_id(conn, organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Ok(id);
	}
	let now = now_millis();
	let monthly = get_plan_limits(PlanId::Free).monthly_emails;
	// Clamped month (Jan 31 + 1 month = Feb 28); TS used local-time
	// `setMonth`, which rolled over into March.
	let period_end = add_months_utc(now, 1);
	if let Some(id) = db::provision_credits(conn, organization_id, monthly, now, period_end)
		.await
		.map_err(ApiError::internal)?
	{
		return Ok(id);
	}
	db::active_credits_id(conn, organization_id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| {
			ApiError::new(500, "Failed to provision credits")
				.why(format!(
					"Could not create or load credits for {organization_id}"
				))
				.fix("Retry the request")
		})
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::extract::parse_json;

	fn number(raw: &str) -> serde_json::Value {
		serde_json::from_str(raw).unwrap()
	}

	#[test]
	fn rejects_fractional_and_oversized_amounts() {
		assert_eq!(validate_amount(&number("1")).unwrap(), 1);
		assert_eq!(validate_amount(&number("10.0")).unwrap(), 10);
		assert_eq!(validate_amount(&number("100000000")).unwrap(), 100_000_000);
		assert_eq!(validate_amount(&number(r#""100""#)).unwrap(), 100);
		assert_eq!(validate_amount(&number(r#"" 25 ""#)).unwrap(), 25);
		for bad in [
			"1.5",
			"0",
			"-3",
			"5000000000",
			"100000001",
			"1e300",
			r#""lots""#,
			r#""""#,
			r#""NaN""#,
			r#""1.5""#,
			"true",
			"null",
		] {
			let error = validate_amount(&number(bad)).unwrap_err();
			assert_eq!(error.status.as_u16(), 422, "{bad}");
			assert_eq!(error.body.errors.as_ref().unwrap()[0].path, "/amount");
		}
	}

	#[test]
	fn body_and_reason() {
		let body: TopupBody =
			parse_json(br#"{"organizationId":"org_1","amount":25,"reason":""}"#).unwrap();
		assert_eq!(validate_amount(&body.amount).unwrap(), 25);
		assert_eq!(topup_reason(body.reason.as_deref()), DEFAULT_REASON);
		assert_eq!(topup_reason(Some("promo")), "promo");
		let missing = parse_json::<TopupBody>(br#"{"amount":25}"#).unwrap_err();
		assert_eq!(missing.status.as_u16(), 422);
		// Elysia's t.Integer coerced numeric strings; so does the port.
		let text: TopupBody = parse_json(br#"{"organizationId":"o","amount":"25"}"#).unwrap();
		assert_eq!(validate_amount(&text.amount).unwrap(), 25);
	}
}
