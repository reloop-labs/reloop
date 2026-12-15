//! Polar webhooks: signature verification (`lib/polar.ts`) and event
//! handling (`lib/polar-webhook.ts`).
//!
//! - [`verify_polar_webhook`]: Standard Webhooks (`webhook-id`,
//!   `webhook-timestamp`, `webhook-signature`; HMAC-SHA256 over
//!   `<id>.<timestamp>.<body>`, ±5 min tolerance, constant-time compare),
//!   tried with the secret as Standard Webhooks expects it (`whsec_` +
//!   base64) and with the raw UTF-8 secret for Polar secrets created before
//!   8 Sep 2026. The raw body bytes are verified; nothing is parsed before.
//! - [`handle_polar_webhook_event`]: applies subscription, credit-pack order,
//!   refund and customer events. Every write runs in one transaction with
//!   `organization_credits` locked first (`lock_org_billing`), the lock the
//!   send path takes, so concurrent deliveries and sends serialize.
//! - [`polar_env_snapshot`]: the boot log line (secrets reduced to flags).

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chrono::{DateTime, NaiveDateTime};
use reloop_service::{
	billing::{
		SubscriptionStatus, credit_pack, credit_pack_price_cents, is_valid_credit_pack_size,
		map_polar_subscription_status, now_millis, polar_status_grants_paid_plan, truncate_millis,
	},
	org_plan::{
		ClosePeriod, LedgerEntry, LedgerEntryType, change_org_plan, close_billing_period,
		downgrade_org_to_free, insert_ledger_entry, refill_credits_from_plan,
	},
};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;

use super::{BillingCtx, PolarBilling, catalog};
use crate::{
	config::Config,
	db::billing as db,
	org_billing::{
		grant_prepaid_credits, is_downgrade, link_polar_customer_to_org, lock_org_billing,
		plan_allowance_change, record_ended_subscription, revoke_refunded_credits,
	},
	state::AppState,
};

/// A verified event: `{ type, data }`.
#[derive(Debug, Clone)]
pub struct PolarEvent {
	pub event_type: String,
	pub data: Map<String, Value>,
}

/// The signature did not verify (→ 403 `webhook_invalid`).
#[derive(Debug, thiserror::Error)]
#[error("Polar webhook verification failed: {0}")]
pub struct WebhookVerificationError(pub &'static str);

/// Why [`verify_polar_webhook`] refused a delivery.
#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
	#[error(transparent)]
	Verification(#[from] WebhookVerificationError),
	/// Signed, but not `{type: string, data: object}`.
	#[error("Polar webhook payload is missing type or data")]
	Malformed,
}

/// The three signature headers, as received.
#[derive(Debug, Clone, Default)]
pub struct WebhookHeaders {
	pub id: String,
	pub timestamp: String,
	pub signature: String,
}

/// Standard Webhooks' tolerance for `webhook-timestamp`, both directions.
pub const TIMESTAMP_TOLERANCE_SECONDS: i64 = 5 * 60;

/// `verifyPolarWebhook`, at the current time.
pub fn verify_polar_webhook(
	body: &[u8],
	headers: &WebhookHeaders,
	secret: &str,
) -> Result<PolarEvent, WebhookError> {
	verify_signature(body, headers, secret, chrono::Utc::now().timestamp())?;
	parse_event(body)
}

/// Checks the signature at `now` (Unix seconds).
pub fn verify_signature(
	body: &[u8],
	headers: &WebhookHeaders,
	secret: &str,
	now: i64,
) -> Result<(), WebhookVerificationError> {
	let secret = secret.trim();
	if secret.is_empty() {
		tracing::warn!(
			reason = "POLAR_WEBHOOK_SECRET is not set",
			"Polar webhook signature rejected"
		);
		return Err(WebhookVerificationError("POLAR_WEBHOOK_SECRET is not set"));
	}
	let result = check_signature(body, headers, secret, now);
	if let Err(WebhookVerificationError(reason)) = &result {
		tracing::warn!(
			reason,
			has_webhook_id = !headers.id.is_empty(),
			has_timestamp = !headers.timestamp.is_empty(),
			has_signature = !headers.signature.is_empty(),
			"Polar webhook signature rejected"
		);
	}
	result
}

fn check_signature(
	body: &[u8],
	headers: &WebhookHeaders,
	secret: &str,
	now: i64,
) -> Result<(), WebhookVerificationError> {
	if headers.id.is_empty() || headers.timestamp.is_empty() || headers.signature.is_empty() {
		return Err(WebhookVerificationError("Missing required headers"));
	}
	// Digits only (the JS library's `parseInt` accepted "123abc").
	if headers.timestamp.len() > 12 || !headers.timestamp.bytes().all(|b| b.is_ascii_digit()) {
		return Err(WebhookVerificationError("Invalid Signature Headers"));
	}
	let timestamp: i64 = headers
		.timestamp
		.parse()
		.map_err(|_| WebhookVerificationError("Invalid Signature Headers"))?;
	if now - timestamp > TIMESTAMP_TOLERANCE_SECONDS {
		return Err(WebhookVerificationError("Message timestamp too old"));
	}
	if timestamp - now > TIMESTAMP_TOLERANCE_SECONDS {
		return Err(WebhookVerificationError("Message timestamp too new"));
	}

	let mut signed = Vec::with_capacity(headers.id.len() + body.len() + 16);
	signed.extend_from_slice(headers.id.as_bytes());
	signed.push(b'.');
	signed.extend_from_slice(timestamp.to_string().as_bytes());
	signed.push(b'.');
	signed.extend_from_slice(body);

	// Standard Webhooks: base64 after an optional `whsec_`. Polar HMAC
	// (secrets before 8 Sep 2026): the UTF-8 bytes of the whole secret.
	let mut keys: Vec<Vec<u8>> = Vec::with_capacity(2);
	if let Ok(key) = B64.decode(secret.strip_prefix("whsec_").unwrap_or(secret)) {
		keys.push(key);
	}
	keys.push(secret.as_bytes().to_vec());

	let candidates: Vec<Vec<u8>> = headers
		.signature
		.split(' ')
		.filter_map(|part| part.split_once(','))
		.filter(|(version, _)| *version == "v1")
		.filter_map(|(_, sig)| B64.decode(sig).ok())
		.take(16)
		.collect();

	let mut matched = false;
	for key in &keys {
		let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
		let expected = ring::hmac::sign(&key, &signed);
		for candidate in &candidates {
			// Constant time; a length mismatch is not secret.
			matched |= bool::from(expected.as_ref().ct_eq(candidate));
		}
	}
	if matched {
		Ok(())
	} else {
		Err(WebhookVerificationError("No matching signature found"))
	}
}

/// `parsePolarWebhookBody`.
pub fn parse_event(body: &[u8]) -> Result<PolarEvent, WebhookError> {
	let value: Value = serde_json::from_slice(body).map_err(|_| WebhookError::Malformed)?;
	let event_type = value.get("type").and_then(Value::as_str);
	let data = value.get("data").and_then(Value::as_object);
	match (event_type, data) {
		(Some(event_type), Some(data)) => Ok(PolarEvent {
			event_type: event_type.to_string(),
			data: data.clone(),
		}),
		_ => Err(WebhookError::Malformed),
	}
}

/// What `handlePolarWebhookEvent` reports: `Applied`, or `Skipped`
/// (logged as "accepted but not applied") with a reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandleOutcome {
	Applied,
	Skipped(&'static str),
}

/// `handlePolarWebhookEvent`. An `Err` answers 500 so Polar retries.
pub async fn handle_polar_webhook_event(
	state: &AppState,
	event: &PolarEvent,
) -> anyhow::Result<HandleOutcome> {
	handle_event(&BillingCtx::from_state(state), event).await
}

/// [`handle_polar_webhook_event`] against any [`PolarBilling`].
pub async fn handle_event<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	event: &PolarEvent,
) -> anyhow::Result<HandleOutcome> {
	let kind = event.event_type.as_str();
	let data = &event.data;
	if kind.starts_with("product.") {
		ctx.catalog.invalidate();
		return Ok(HandleOutcome::Applied);
	}
	if kind.starts_with("subscription.") {
		return apply_subscription(ctx, data).await;
	}
	if kind == "order.paid" && is_credit_pack_order(data) {
		return apply_credit_purchase(ctx, data).await;
	}
	// `order.refunded` carries the cumulative refunded amount; `order.updated`
	// can carry it too. Revoking is idempotent per cumulative amount.
	if matches!(kind, "order.refunded" | "order.updated")
		&& is_credit_pack_order(data)
		&& int(field(data, "refundedAmount", "refunded_amount")).unwrap_or(0) > 0
	{
		return apply_credit_refund(ctx, data).await;
	}
	if kind.starts_with("customer.") || kind.starts_with("order.") {
		return apply_customer_link(ctx, kind, data).await;
	}
	Ok(HandleOutcome::Applied)
}

// ─── Payload accessors ────────────────────────────────────────────────────

/// `field(data, camel, snake)`: `data[camel] ?? data[snake]`.
fn field<'a>(data: &'a Map<String, Value>, camel: &str, snake: &str) -> Option<&'a Value> {
	data.get(camel)
		.filter(|v| !v.is_null())
		.or_else(|| data.get(snake))
}

/// `str`: a non-empty string.
fn text(value: Option<&Value>) -> Option<&str> {
	value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
	value.and_then(Value::as_object)
}

/// `num`, restricted to integers: amounts are cents and counts are whole
/// emails, so a fractional value is treated as missing.
fn int(value: Option<&Value>) -> Option<i64> {
	match value? {
		Value::Number(n) => n.as_i64().or_else(|| {
			let f = n.as_f64()?;
			(f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
		}),
		Value::String(s) => {
			let s = s.trim();
			if s.is_empty() {
				return None;
			}
			s.parse::<i64>().ok().or_else(|| {
				let f: f64 = s.parse().ok()?;
				(f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
			})
		}
		_ => None,
	}
}

fn boolean(value: Option<&Value>) -> Option<bool> {
	value.and_then(Value::as_bool)
}

/// `date`: an ISO string (Polar sends microseconds; kept to milliseconds
/// like a JS `Date`) or epoch milliseconds.
fn date(value: Option<&Value>) -> Option<NaiveDateTime> {
	let parsed = match value? {
		Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
			.map(|d| d.naive_utc())
			.ok()
			.or_else(|| NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M:%S%.f").ok()),
		Value::Number(n) => n
			.as_i64()
			.and_then(DateTime::from_timestamp_millis)
			.map(|d| d.naive_utc()),
		_ => None,
	}?;
	Some(truncate_millis(parsed))
}

fn metadata(data: &Map<String, Value>) -> Option<&Map<String, Value>> {
	object(field(data, "metadata", "metadata"))
}

fn customer_external_id(data: &Map<String, Value>) -> Option<&str> {
	object(field(data, "customer", "customer"))
		.and_then(|c| text(field(c, "externalId", "external_id")))
		.or_else(|| text(field(data, "externalCustomerId", "external_customer_id")))
}

fn product_id_from(data: &Map<String, Value>) -> Option<&str> {
	text(field(data, "productId", "product_id"))
		.or_else(|| object(field(data, "product", "product")).and_then(|p| text(p.get("id"))))
}

/// `polarCustomerIdFromEvent`: on `customer.*` events the payload is the
/// customer; elsewhere `id` is the order / subscription and the customer is
/// `customer_id` (or `customer.id`).
pub fn polar_customer_id_from_event<'a>(
	event_type: &str,
	data: &'a Map<String, Value>,
) -> Option<&'a str> {
	if event_type.starts_with("customer.") {
		return text(data.get("id"));
	}
	text(field(data, "customerId", "customer_id"))
		.or_else(|| object(field(data, "customer", "customer")).and_then(|c| text(c.get("id"))))
}

fn is_credit_pack_order(data: &Map<String, Value>) -> bool {
	text(metadata(data).and_then(|m| m.get("kind"))) == Some("credits")
}

/// Amount paid for the order after discounts, before tax.
fn order_net_cents(data: &Map<String, Value>) -> Option<i64> {
	if let Some(net) = int(field(data, "netAmount", "net_amount")) {
		return Some(net);
	}
	// Older payloads: derive it, but only when both parts are present.
	let subtotal = int(field(data, "subtotalAmount", "subtotal_amount"))?;
	let discount = int(field(data, "discountAmount", "discount_amount"))?;
	subtotal.checked_sub(discount)
}

// ─── Credit pack math (exact integers) ────────────────────────────────────

/// `creditPackEmailsForOrder`: what checkout asked for, capped by what was
/// paid after discounts and before tax (Polar `net_amount`).
pub fn credit_pack_emails_for_order(requested_emails: Option<i64>, net_cents: Option<i64>) -> i64 {
	let requested = requested_emails.unwrap_or(0);
	if !is_valid_credit_pack_size(requested) {
		return 0;
	}
	let Some(net) = net_cents.filter(|n| *n > 0) else {
		return 0;
	};
	if net >= credit_pack_price_cents(requested) {
		return requested;
	}
	let cents_per_step = credit_pack_price_cents(credit_pack::STEP_EMAILS);
	(net / cents_per_step) * credit_pack::STEP_EMAILS
}

/// `creditPackEmailsToRevoke`: the running total of credits owed back for a
/// cumulative refund: all once the refund covers what was paid, otherwise
/// the refunded share rounded up.
pub fn credit_pack_emails_to_revoke(
	granted_emails: i32,
	paid_cents: Option<i64>,
	refunded_cents: i64,
) -> i32 {
	let granted = granted_emails.max(0);
	if granted == 0 || refunded_cents <= 0 {
		return 0;
	}
	let paid = paid_cents.unwrap_or(0);
	if paid <= 0 || refunded_cents >= paid {
		return granted;
	}
	let share = (i128::from(granted) * i128::from(refunded_cents) + i128::from(paid) - 1)
		/ i128::from(paid);
	i32::try_from(share.min(i128::from(granted))).unwrap_or(granted)
}

// ─── Organization resolution ──────────────────────────────────────────────

/// `resolveOrganizationId`. Our Polar customers carry `external_id` = org
/// id; if the metadata names another organization, someone set it by hand
/// and neither is trusted. An organization that does not exist resolves to
/// `None` (the TS failed later on a foreign key and made Polar retry).
async fn resolve_organization_id(
	conn: &mut PgConnection,
	data: &Map<String, Value>,
) -> anyhow::Result<Option<String>> {
	let meta = metadata(data);
	let from_metadata = text(meta.and_then(|m| m.get("organization_id")))
		.or_else(|| text(meta.and_then(|m| m.get("organizationId"))));
	let external_id = customer_external_id(data);

	if let (Some(from_metadata), Some(external_id)) = (from_metadata, external_id)
		&& from_metadata != external_id
	{
		tracing::warn!(
			metadata_organization_id = from_metadata,
			customer_external_id = external_id,
			"Polar event metadata and customer disagree on the org"
		);
		return Ok(None);
	}
	if let Some(id) = from_metadata.or(external_id) {
		if crate::db::organization_exists(&mut *conn, id).await? {
			return Ok(Some(id.to_string()));
		}
		if from_metadata.is_some() {
			tracing::warn!(
				organization_id = id,
				"Polar event names an unknown organization"
			);
			return Ok(None);
		}
	}

	let polar_customer_id = text(field(data, "customerId", "customer_id"))
		.or_else(|| object(field(data, "customer", "customer")).and_then(|c| text(c.get("id"))));
	if let Some(customer_id) = polar_customer_id {
		return Ok(db::organization_for_polar_customer(conn, customer_id).await?);
	}
	Ok(None)
}

// ─── Handlers ─────────────────────────────────────────────────────────────

/// True when the order is for the one-time credits product.
async fn is_credits_product_order<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	data: &Map<String, Value>,
) -> anyhow::Result<bool> {
	let product_id = product_id_from(data);
	if !ctx.credits_product_id.is_empty() {
		return Ok(product_id == Some(ctx.credits_product_id));
	}
	let product = object(field(data, "product", "product"));
	if catalog::is_credits_product(product.and_then(|p| object(p.get("metadata")))) {
		return Ok(true);
	}
	let Some(product_id) = product_id else {
		return Ok(false);
	};
	if !ctx.polar.enabled() {
		return Ok(false);
	}
	let configured = catalog::polar_credits_product_id(ctx.catalog, ctx.polar, "").await?;
	Ok(configured.as_deref() == Some(product_id))
}

async fn apply_credit_purchase<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	data: &Map<String, Value>,
) -> anyhow::Result<HandleOutcome> {
	let mut conn = ctx.db.acquire().await?;
	let org = resolve_organization_id(&mut conn, data).await?;
	drop(conn);
	let order_id = text(data.get("id"));
	let (Some(org), Some(order_id)) = (org, order_id) else {
		tracing::warn!(
			polar_order_id = order_id,
			"Polar credit order missing organization or order id"
		);
		return Ok(HandleOutcome::Skipped("organization_not_found"));
	};

	// Metadata says "credits", but only the credits product, paid in USD,
	// may grant: metadata alone does not prove what was bought.
	let currency = text(data.get("currency")).map(str::to_lowercase);
	if currency.as_deref() != Some("usd") {
		tracing::warn!(
			organization_id = %org,
			polar_order_id = order_id,
			currency = currency.as_deref(),
			"Polar credit order not in USD; not granting"
		);
		return Ok(HandleOutcome::Skipped("unsupported_currency"));
	}
	if boolean(data.get("paid")) == Some(false) {
		return Ok(HandleOutcome::Skipped("order_not_paid"));
	}
	if !is_credits_product_order(ctx, data).await? {
		tracing::warn!(
			organization_id = %org,
			polar_order_id = order_id,
			product_id = product_id_from(data),
			"Polar credit order is not for the credits product"
		);
		return Ok(HandleOutcome::Skipped("not_credits_product"));
	}

	let requested = int(metadata(data).and_then(|m| m.get("emails")));
	let net_cents = order_net_cents(data);
	let emails = credit_pack_emails_for_order(requested, net_cents);
	if Some(emails) != requested {
		tracing::warn!(
			organization_id = %org,
			polar_order_id = order_id,
			requested_emails = requested,
			net_cents,
			granted_emails = emails,
			"Polar credit order amount does not match the pack"
		);
	}
	if emails <= 0 {
		return Ok(HandleOutcome::Applied);
	}
	let emails = i32::try_from(emails)?;

	let mut tx = ctx.db.begin().await?;
	let result = grant_prepaid_credits(
		&mut tx,
		&org,
		emails,
		order_id,
		|granted, cents| credit_pack_emails_to_revoke(granted, net_cents, cents),
		now_millis(),
	)
	.await?;
	if let Some(customer_id) = polar_customer_id_from_event("order.paid", data) {
		link_polar_customer_to_org(&mut tx, &org, customer_id).await?;
	}
	tx.commit().await?;
	tracing::info!(
		organization_id = %org,
		polar_order_id = order_id,
		emails,
		balance = result.balance,
		"{}",
		if result.granted {
			"Granted prepaid email credits"
		} else {
			"Credit order already granted"
		}
	);
	Ok(HandleOutcome::Applied)
}

async fn apply_credit_refund<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	data: &Map<String, Value>,
) -> anyhow::Result<HandleOutcome> {
	let mut tx = ctx.db.begin().await?;
	let org = resolve_organization_id(&mut tx, data).await?;
	let order_id = text(data.get("id"));
	let (Some(org), Some(order_id)) = (org, order_id) else {
		tracing::warn!(
			polar_order_id = order_id,
			"Polar credit refund missing organization or order id"
		);
		return Ok(HandleOutcome::Skipped("organization_not_found"));
	};
	let refunded_cents = int(field(data, "refundedAmount", "refunded_amount")).unwrap_or(0);
	let paid_cents = order_net_cents(data);

	let result = revoke_refunded_credits(
		&mut tx,
		&org,
		order_id,
		refunded_cents,
		|granted, cents| credit_pack_emails_to_revoke(granted, paid_cents, cents),
		now_millis(),
	)
	.await?;
	tx.commit().await?;
	tracing::info!(
		organization_id = %org,
		polar_order_id = order_id,
		refunded_cents,
		revoked = result.revoked,
		shortfall = result.shortfall,
		balance = result.balance,
		skipped = result.skipped,
		"Processed Polar credit pack refund"
	);
	Ok(HandleOutcome::Applied)
}

async fn apply_customer_link<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	event_type: &str,
	data: &Map<String, Value>,
) -> anyhow::Result<HandleOutcome> {
	let mut tx = ctx.db.begin().await?;
	let org = resolve_organization_id(&mut tx, data).await?;
	let customer_id = polar_customer_id_from_event(event_type, data);
	if let (Some(org), Some(customer_id)) = (org, customer_id) {
		link_polar_customer_to_org(&mut tx, &org, customer_id).await?;
	}
	tx.commit().await?;
	Ok(HandleOutcome::Applied)
}

async fn apply_subscription<P: PolarBilling>(
	ctx: &BillingCtx<'_, P>,
	data: &Map<String, Value>,
) -> anyhow::Result<HandleOutcome> {
	let mut conn = ctx.db.acquire().await?;
	let org = resolve_organization_id(&mut conn, data).await?;
	drop(conn);
	let polar_subscription_id = text(data.get("id"));
	let Some(org) = org else {
		tracing::warn!(
			polar_subscription_id,
			"Polar subscription webhook missing organization mapping"
		);
		return Ok(HandleOutcome::Skipped("organization_not_found"));
	};
	let polar_customer_id = polar_customer_id_from_event("subscription", data);

	// Polar lookups (network) stay outside the row lock below.
	let product = object(field(data, "product", "product"));
	let incoming_plan = catalog::plan_id_from_polar_product(
		ctx.catalog,
		product_id_from(data),
		product.and_then(|p| text(p.get("name"))),
		product.and_then(|p| object(p.get("metadata"))),
		ctx.polar.enabled().then_some(ctx.polar),
	)
	.await?;
	// A missing or unknown status (`incomplete` included) is not proof of
	// payment: it must neither grant nor revoke anything.
	let raw_status = text(data.get("status")).unwrap_or_default();
	let status = map_polar_subscription_status(raw_status);
	let cancel_at_period_end =
		boolean(field(data, "cancelAtPeriodEnd", "cancel_at_period_end")).unwrap_or(false);
	let canceled_at = date(field(data, "canceledAt", "canceled_at"));
	let event_period_start = date(field(data, "currentPeriodStart", "current_period_start"));
	let event_period_end = date(field(data, "currentPeriodEnd", "current_period_end"));

	let mut tx = ctx.db.begin().await?;
	let billing = lock_org_billing(&mut tx, &org).await?;
	let now = now_millis();
	let held = billing.subscription.polar_subscription_id.as_deref();
	let same_subscription = polar_subscription_id.is_some() && polar_subscription_id == held;

	let Some(status) = status else {
		tracing::warn!(
			organization_id = %org,
			polar_subscription_id,
			polar_status = raw_status,
			"Polar subscription status not actionable; keeping state"
		);
		link_customer(&mut tx, &org, polar_customer_id).await?;
		tx.commit().await?;
		return Ok(HandleOutcome::Applied);
	};

	// Ended subscription (`revoked`, `canceled` once the period is over,
	// `incomplete_expired`). A cancel that only sets cancel_at_period_end
	// stays `active` and keeps the paid plan until Polar revokes it. Only
	// the subscription the plan came from can take it away.
	if status == SubscriptionStatus::Cancelled {
		// Final in Polar: remember it so it is never adopted later.
		if let Some(id) = polar_subscription_id {
			record_ended_subscription(&mut tx, &billing, id).await?;
		}
		if !same_subscription {
			tracing::info!(
				organization_id = %org,
				polar_subscription_id,
				active_subscription_id = held,
				"Ignoring end of a Polar subscription we do not hold"
			);
			tx.commit().await?;
			return Ok(HandleOutcome::Applied);
		}
		let period = downgrade_org_to_free(&mut tx, &billing, now).await?;
		db::update_subscription(
			&mut tx,
			&billing.subscription.id,
			&db::SubscriptionUpdate {
				plan_id: Some(period.plan_id),
				status: status.as_str(),
				polar_subscription_id: None,
				polar_customer_id,
				current_period_start: period.period_start,
				current_period_end: period.period_end,
				cancel_at_period_end,
				canceled_at: Some(
					canceled_at
						.or(billing.subscription.canceled_at)
						.unwrap_or(now),
				),
				past_due_since: None,
				updated_at: now,
			},
		)
		.await?;
		link_customer(&mut tx, &org, polar_customer_id).await?;
		tx.commit().await?;
		return Ok(HandleOutcome::Applied);
	}

	// An ended subscription is final in Polar: a late retry of an older
	// event for it (any status) changes nothing.
	if let Some(id) = polar_subscription_id
		&& db::subscription_marked_ended(&mut tx, &org, id).await?
	{
		tracing::warn!(
			organization_id = %org,
			polar_subscription_id = id,
			"Ignoring a Polar subscription that already ended"
		);
		link_customer(&mut tx, &org, polar_customer_id).await?;
		tx.commit().await?;
		return Ok(HandleOutcome::Skipped("subscription_ended"));
	}
	let period_start = event_period_start.unwrap_or(billing.subscription.current_period_start);
	let period_end = event_period_end.unwrap_or(billing.subscription.current_period_end);

	// Retries can deliver an older event after a newer one. For the same
	// subscription, never move the period backwards (it would reset usage).
	if same_subscription && period_start < billing.subscription.current_period_start {
		tracing::info!(
			organization_id = %org,
			polar_subscription_id,
			event_period_start = %reloop_service::billing::iso(period_start),
			current_period_start = %reloop_service::billing::iso(billing.subscription.current_period_start),
			"Ignoring out-of-order Polar subscription event"
		);
		tx.commit().await?;
		return Ok(HandleOutcome::Applied);
	}

	if !polar_status_grants_paid_plan(raw_status) {
		// trialing / past_due / unpaid / paused: not paid. Never adopt such a
		// subscription or move the org onto its plan. For the one we hold,
		// record the status (past_due starts the send-path grace clock) but
		// keep plan and credits: the refill waits for `active`.
		if !same_subscription {
			tracing::warn!(
				organization_id = %org,
				polar_subscription_id,
				polar_status = raw_status,
				"Ignoring unpaid Polar subscription we do not hold"
			);
			link_customer(&mut tx, &org, polar_customer_id).await?;
			tx.commit().await?;
			return Ok(HandleOutcome::Applied);
		}
		let past_due_since = (status == SubscriptionStatus::PastDue)
			.then(|| billing.subscription.past_due_since.unwrap_or(now));
		db::update_subscription(
			&mut tx,
			&billing.subscription.id,
			&db::SubscriptionUpdate {
				plan_id: None,
				status: status.as_str(),
				polar_subscription_id: None,
				polar_customer_id,
				current_period_start: period_start,
				current_period_end: period_end,
				cancel_at_period_end,
				canceled_at,
				past_due_since,
				updated_at: now,
			},
		)
		.await?;
		link_customer(&mut tx, &org, polar_customer_id).await?;
		tx.commit().await?;
		return Ok(HandleOutcome::Applied);
	}

	// Paid (`active`). Adopting a subscription we do not hold yet is gated
	// (the TS adopted any active one): ended ones were refused above, one
	// whose product maps to no plan is not adopted, and none
	// replaces a held subscription that is still live, so two paid
	// subscriptions cannot take turns refilling the allowance.
	if !same_subscription {
		let skip = if incoming_plan.is_none() {
			Some("unknown_plan")
		} else if held.is_some()
			&& billing.subscription.status != SubscriptionStatus::Cancelled.as_str()
		{
			Some("second_subscription")
		} else {
			None
		};
		if let Some(reason) = skip {
			tracing::error!(
				organization_id = %org,
				polar_subscription_id,
				active_subscription_id = held,
				held_status = %billing.subscription.status,
				product_id = product_id_from(data),
				reason,
				"Not adopting this Polar subscription; review it in Polar"
			);
			link_customer(&mut tx, &org, polar_customer_id).await?;
			tx.commit().await?;
			return Ok(HandleOutcome::Skipped(reason));
		}
	}

	// Apply the plan and, on a new period, refill.
	let period_changed = billing.credits.current_period_start != period_start;
	if period_changed {
		close_billing_period(
			&mut tx,
			&ClosePeriod {
				organization_id: &org,
				period_start: billing.credits.current_period_start,
				period_end: billing.credits.current_period_end,
				plan_id: billing.plan.plan_id,
				included_emails: billing.credits.monthly_credits,
				emails_used: billing.credits.credits_used,
				polar_order_id: None,
			},
		)
		.await?;
	}

	// Downgrades only take effect when a period starts. Checkout does not
	// offer them, but Polar's customer portal can switch the product; a
	// cheaper product for the subscription we hold is applied only on the
	// first paid event of a period (the renewal). Any later event in the
	// same period (a mid-period portal switch, a replay) keeps the current
	// plan and balance until the next renewal.
	// The period is marked on adoption too, so later events of the adopted
	// subscription's first period are not mistaken for a renewal.
	let first_event_of_period = match polar_subscription_id {
		Some(id) => mark_polar_period(&mut tx, &billing, id, period_start).await?,
		None => true,
	};
	let incoming_plan = incoming_plan.map(|p| {
		if same_subscription && !first_event_of_period && is_downgrade(billing.plan.plan_id, p) {
			billing.plan.plan_id
		} else {
			p
		}
	});
	let plan_changes = incoming_plan.is_some_and(|p| p != billing.plan.plan_id);
	let mut monthly_emails = billing.plan.monthly_emails;
	if let Some(next) = incoming_plan.filter(|_| plan_changes) {
		let limits = change_org_plan(&mut tx, &org, next).await?;
		monthly_emails = i32::try_from(limits.monthly_emails)?;
	}

	if period_changed {
		refill_credits_from_plan(
			&mut tx,
			&billing.credits.id,
			&org,
			monthly_emails,
			period_start,
			period_end,
		)
		.await?;
	} else if same_subscription
		&& billing.subscription.status != SubscriptionStatus::Active.as_str()
		&& billing.credits.monthly_credits < billing.plan.monthly_emails
	{
		// The renewal is paid after a local rollover already opened this
		// period with only the Free allowance (`rollover_allowance`): top
		// it up to the plan, keeping what was used.
		let delta = i64::from(monthly_emails) - i64::from(billing.credits.monthly_credits);
		db::resize_current_period(&mut tx, &billing.credits.id, monthly_emails, delta, now).await?;
	} else if plan_changes {
		// Mid-period plan change on the same subscription: usage carries
		// over and the balance moves by the whole allowance difference, from
		// the locked row (Pro with 10,000 used → Growth keeps the 10,000 used
		// and has 90,000 left). Moving the balance instead of recomputing
		// `monthly − credits_used` (the TS) keeps top-ups and does not charge
		// prepaid-funded sends again.
		let delta = plan_allowance_change(billing.credits.monthly_credits, monthly_emails);
		db::resize_current_period(&mut tx, &billing.credits.id, monthly_emails, delta, now).await?;
	}

	db::update_subscription(
		&mut tx,
		&billing.subscription.id,
		&db::SubscriptionUpdate {
			plan_id: Some(incoming_plan.unwrap_or(billing.plan.plan_id)),
			status: status.as_str(),
			polar_subscription_id,
			polar_customer_id,
			current_period_start: period_start,
			current_period_end: period_end,
			cancel_at_period_end,
			canceled_at,
			past_due_since: None,
			updated_at: now,
		},
	)
	.await?;
	link_customer(&mut tx, &org, polar_customer_id).await?;
	tx.commit().await?;
	Ok(HandleOutcome::Applied)
}

/// Records that Polar's paid event for this period of the subscription was
/// applied; `true` when this is the first one (the renewal).
async fn mark_polar_period(
	conn: &mut PgConnection,
	billing: &reloop_service::org_plan::OrgBillingRow,
	polar_subscription_id: &str,
	period_start: NaiveDateTime,
) -> anyhow::Result<bool> {
	let organization_id = billing.plan.organization_id.as_str();
	let reference = db::polar_period_reference(polar_subscription_id, period_start);
	let entry_type = LedgerEntryType::PeriodReset;
	if db::ledger_reference_exists(conn, organization_id, entry_type.as_str(), &reference).await? {
		return Ok(false);
	}
	insert_ledger_entry(
		conn,
		&LedgerEntry {
			organization_id,
			organization_credits_id: &billing.credits.id,
			entry_type,
			delta: 0,
			balance_after: billing.credits.credits_remaining,
			reason: Some("Polar billing period confirmed"),
			reference_id: Some(&reference),
		},
	)
	.await?;
	Ok(true)
}

async fn link_customer(
	conn: &mut PgConnection,
	organization_id: &str,
	polar_customer_id: Option<&str>,
) -> anyhow::Result<()> {
	if let Some(customer_id) = polar_customer_id {
		link_polar_customer_to_org(conn, organization_id, customer_id).await?;
	}
	Ok(())
}

// ─── Boot log ─────────────────────────────────────────────────────────────

/// `describeSecretEnv`: whether a secret is set, never any part of it.
pub fn describe_secret_env(raw: &str) -> Value {
	let trimmed = raw.trim();
	json!({
		"set": !trimmed.is_empty(),
		"hadWhitespace": raw != trimmed,
		"looksLikeStandardWebhooks": trimmed.starts_with("whsec_"),
	})
}

/// `polarEnvSnapshot`.
pub fn polar_env_snapshot(config: &Config) -> Value {
	json!({
		"BILLING_ENABLED": config.billing_enabled,
		"POLAR_SERVER": config.polar_server.as_str(),
		"BASE_URL": config.base_url,
		"POLAR_ACCESS_TOKEN": describe_secret_env(&std::env::var("POLAR_ACCESS_TOKEN").unwrap_or_default()),
		"POLAR_WEBHOOK_SECRET": describe_secret_env(&std::env::var("POLAR_WEBHOOK_SECRET").unwrap_or_default()),
	})
}

#[cfg(test)]
mod db_tests;

#[cfg(test)]
pub mod tests {
	use super::*;

	pub const STANDARD_SECRET_RAW: &str = "reloop-polar-std-secret";

	pub fn standard_secret() -> String {
		format!("whsec_{}", B64.encode(STANDARD_SECRET_RAW))
	}

	/// What `new Webhook(librarySecret).sign(id, now, body)` produces.
	pub fn sign(body: &[u8], key: &[u8], id: &str, timestamp: i64) -> WebhookHeaders {
		let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
		let mut signed = format!("{id}.{timestamp}.").into_bytes();
		signed.extend_from_slice(body);
		let tag = ring::hmac::sign(&key, &signed);
		WebhookHeaders {
			id: id.into(),
			timestamp: timestamp.to_string(),
			signature: format!("v1,{}", B64.encode(tag.as_ref())),
		}
	}

	/// Signed with the Standard Webhooks secret, now.
	pub fn signed(body: &[u8], id: &str) -> WebhookHeaders {
		sign(
			body,
			STANDARD_SECRET_RAW.as_bytes(),
			id,
			chrono::Utc::now().timestamp(),
		)
	}

	const BODY: &[u8] =
		br#"{"type":"subscription.updated","data":{"id":"sub_1","status":"active"}}"#;
	const NOW: i64 = 1_800_000_000;

	#[test]
	fn accepts_polar_hmac_signatures() {
		let secret = "reloop-polar-hmac-secret";
		let headers = sign(BODY, secret.as_bytes(), "msg_1", NOW);
		verify_signature(BODY, &headers, secret, NOW).unwrap();
		let event = parse_event(BODY).unwrap();
		assert_eq!(event.event_type, "subscription.updated");
		assert_eq!(event.data["id"], "sub_1");
	}

	#[test]
	fn accepts_standard_webhooks_signatures() {
		let headers = sign(BODY, STANDARD_SECRET_RAW.as_bytes(), "msg_1", NOW);
		verify_signature(BODY, &headers, &standard_secret(), NOW).unwrap();
		// Surrounding whitespace in the env var is ignored.
		verify_signature(BODY, &headers, &format!(" {} ", standard_secret()), NOW).unwrap();
	}

	#[test]
	fn accepts_one_of_several_signatures() {
		let good = sign(BODY, STANDARD_SECRET_RAW.as_bytes(), "msg_1", NOW);
		let headers = WebhookHeaders {
			signature: format!("v1,AAAA v2,zzz {}", good.signature),
			..good
		};
		verify_signature(BODY, &headers, &standard_secret(), NOW).unwrap();
	}

	#[test]
	fn rejects_a_mismatched_or_empty_secret() {
		let headers = sign(BODY, STANDARD_SECRET_RAW.as_bytes(), "msg_1", NOW);
		assert!(verify_signature(BODY, &headers, "another-secret", NOW).is_err());
		assert!(verify_signature(BODY, &headers, "  ", NOW).is_err());
		assert!(verify_signature(BODY, &headers, "", NOW).is_err());
	}

	#[test]
	fn rejects_tampering() {
		let headers = sign(BODY, STANDARD_SECRET_RAW.as_bytes(), "msg_1", NOW);
		let secret = standard_secret();
		let tampered =
			br#"{"type":"subscription.updated","data":{"id":"sub_2","status":"active"}}"#;
		assert!(verify_signature(tampered, &headers, &secret, NOW).is_err());
		// webhook-id is covered, so it cannot be swapped to dodge the dedupe.
		let swapped = WebhookHeaders {
			id: "msg_2".into(),
			..headers.clone()
		};
		assert!(verify_signature(BODY, &swapped, &secret, NOW).is_err());
		let v2 = WebhookHeaders {
			signature: headers.signature.replace("v1,", "v2,"),
			..headers.clone()
		};
		assert!(verify_signature(BODY, &v2, &secret, NOW).is_err());
		let missing = WebhookHeaders {
			signature: String::new(),
			..headers
		};
		assert!(verify_signature(BODY, &missing, &secret, NOW).is_err());
	}

	#[test]
	fn rejects_stale_future_and_malformed_timestamps() {
		let secret = standard_secret();
		let key = STANDARD_SECRET_RAW.as_bytes();
		let old = sign(BODY, key, "m", NOW - TIMESTAMP_TOLERANCE_SECONDS - 1);
		assert!(verify_signature(BODY, &old, &secret, NOW).is_err());
		let edge = sign(BODY, key, "m", NOW - TIMESTAMP_TOLERANCE_SECONDS);
		assert!(verify_signature(BODY, &edge, &secret, NOW).is_ok());
		let future = sign(BODY, key, "m", NOW + TIMESTAMP_TOLERANCE_SECONDS + 1);
		assert!(verify_signature(BODY, &future, &secret, NOW).is_err());
		let mut junk = sign(BODY, key, "m", NOW);
		junk.timestamp = format!("{NOW}abc");
		assert!(verify_signature(BODY, &junk, &secret, NOW).is_err());
		junk.timestamp = "-1".into();
		assert!(verify_signature(BODY, &junk, &secret, NOW).is_err());
	}

	#[test]
	fn signed_but_malformed_bodies_are_rejected() {
		assert!(matches!(parse_event(b"nope"), Err(WebhookError::Malformed)));
		assert!(matches!(
			parse_event(br#"{"type":"x","data":[]}"#),
			Err(WebhookError::Malformed)
		));
		assert!(matches!(
			parse_event(br#"{"data":{}}"#),
			Err(WebhookError::Malformed)
		));
	}

	#[test]
	fn customer_ids_come_from_the_right_field() {
		let order = json!({ "id": "ord_1", "customer_id": "cus_1", "customer": { "id": "cus_1" } });
		let order = order.as_object().unwrap();
		assert_eq!(
			polar_customer_id_from_event("order.created", order),
			Some("cus_1")
		);
		let nested = json!({ "id": "ord_1", "customer": { "id": "cus_3" } });
		assert_eq!(
			polar_customer_id_from_event("order.created", nested.as_object().unwrap()),
			Some("cus_3")
		);
		let customer = json!({ "id": "cus_2" });
		assert_eq!(
			polar_customer_id_from_event("customer.updated", customer.as_object().unwrap()),
			Some("cus_2")
		);
	}

	#[test]
	fn credit_packs_grant_only_what_was_paid() {
		assert_eq!(
			credit_pack_emails_for_order(Some(10_000), Some(500)),
			10_000
		);
		assert_eq!(
			credit_pack_emails_for_order(Some(10_000), Some(600)),
			10_000
		);
		assert_eq!(credit_pack_emails_for_order(Some(10_000), Some(150)), 3_000);
		assert_eq!(credit_pack_emails_for_order(Some(10_000), Some(149)), 2_000);
		assert_eq!(credit_pack_emails_for_order(Some(10_000), Some(0)), 0);
		assert_eq!(credit_pack_emails_for_order(Some(10_000), Some(-5)), 0);
		assert_eq!(credit_pack_emails_for_order(None, Some(500)), 0);
		assert_eq!(credit_pack_emails_for_order(Some(999), Some(500)), 0);
		assert_eq!(credit_pack_emails_for_order(Some(10_000), None), 0);
	}

	#[test]
	fn refunds_revoke_their_share_rounded_up() {
		assert_eq!(credit_pack_emails_to_revoke(10_000, Some(500), 500), 10_000);
		assert_eq!(credit_pack_emails_to_revoke(10_000, Some(500), 101), 2_020);
		assert_eq!(credit_pack_emails_to_revoke(10_000, Some(500), 100), 2_000);
		assert_eq!(credit_pack_emails_to_revoke(10_000, Some(500), 1), 20);
		assert_eq!(credit_pack_emails_to_revoke(0, Some(500), 500), 0);
		assert_eq!(credit_pack_emails_to_revoke(10_000, Some(500), 0), 0);
		assert_eq!(credit_pack_emails_to_revoke(10_000, None, 1), 10_000);
		assert_eq!(credit_pack_emails_to_revoke(3, Some(3), 1), 1);
	}

	#[test]
	fn payload_numbers_are_integers_only() {
		let v = |j: Value| int(Some(&j));
		assert_eq!(v(json!(500)), Some(500));
		assert_eq!(v(json!(500.0)), Some(500));
		assert_eq!(v(json!("10000")), Some(10_000));
		assert_eq!(v(json!(" 42 ")), Some(42));
		assert_eq!(v(json!(1.5)), None);
		assert_eq!(v(json!("1e400")), None);
		assert_eq!(v(json!("")), None);
		assert_eq!(v(json!(true)), None);
	}

	#[test]
	fn dates_keep_milliseconds() {
		let d = date(Some(&json!("2026-12-01T10:00:00.123456Z"))).unwrap();
		assert_eq!(reloop_service::billing::iso(d), "2026-12-01T10:00:00.123Z");
		let d = date(Some(&json!(1_764_583_200_000_i64))).unwrap();
		assert_eq!(reloop_service::billing::iso(d), "2025-12-01T10:00:00.000Z");
		assert_eq!(date(Some(&json!("not a date"))), None);
		assert_eq!(date(Some(&Value::Null)), None);
	}

	#[test]
	fn net_amount_falls_back_to_subtotal_minus_discount() {
		let o = |j: Value| order_net_cents(j.as_object().unwrap());
		assert_eq!(o(json!({ "net_amount": 500 })), Some(500));
		assert_eq!(o(json!({ "netAmount": 450, "net_amount": 1 })), Some(450));
		assert_eq!(
			o(json!({ "subtotal_amount": 500, "discount_amount": 100 })),
			Some(400)
		);
		assert_eq!(o(json!({ "subtotal_amount": 500 })), None);
	}

	#[test]
	fn secret_descriptions_hold_no_part_of_the_secret() {
		let d = describe_secret_env(" whsec_abc123 ");
		assert_eq!(d["set"], true);
		assert_eq!(d["hadWhitespace"], true);
		assert_eq!(d["looksLikeStandardWebhooks"], true);
		assert!(!d.to_string().contains("abc123"));
		assert_eq!(describe_secret_env("")["set"], false);
		let secret = "polar_oat_ABCDEF1234567890WXYZ";
		let described = describe_secret_env(secret).to_string();
		for fragment in ["polar_", "WXYZ", "ABCDEF"] {
			assert!(!described.contains(fragment));
		}
		assert!(!described.contains(&secret.len().to_string()));
	}
}
