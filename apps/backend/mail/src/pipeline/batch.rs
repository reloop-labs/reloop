//! `sendBatchController` (`send-batch.controllers.ts`) and the pure helpers
//! of `lib/batch.ts` (`parseBatchValidationMode`,
//! `deriveBatchItemIdempotencyKey`, `toBatchItemError`,
//! `mapWithConcurrency`).
//!
//! The batch endpoint fans each email out through the normal single-send
//! pipeline (no contacts are created or stored), so these only cover what
//! is batch-specific: preflight, per-item idempotency keys, bounded
//! concurrency and per-item error serialization.

use std::collections::{BTreeMap, HashMap};

use futures_util::{StreamExt, future::join_all, stream};
use reloop_service::ApiError;

use super::{SendContext, controller::send_email_controller};
use crate::js::{js_trim, slice16};
use crate::{
	errors::{SendError, SendResult},
	gates::credits::assert_has_credits_for,
	guards::{
		domain::verify_domain_auth_step2,
		from_address::{check_scope_allows_from, parse_from_address_step1},
		outbound::{OutboundInput, run_outbound_guard},
	},
	models::{BatchItem, BatchItemError, SendBatchResponse, SendEmailBody},
	state::AppState,
};

pub const BATCH_MAX_EMAILS: usize = 100;
/// Parallel sends per batch request. Keeps KumoMTA/DB pressure bounded.
pub const BATCH_SEND_CONCURRENCY: usize = 5;

/// Matches the single-send cap so derived keys fit the same column.
const IDEMPOTENCY_KEY_MAX: usize = 500;

/// `x-batch-validation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchValidationMode {
	Strict,
	Permissive,
}

impl BatchValidationMode {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Strict => "strict",
			Self::Permissive => "permissive",
		}
	}
}

/// `parseBatchValidationMode`: anything but `permissive` (trimmed, any
/// case) is strict.
pub fn parse_batch_validation_mode(value: Option<&str>) -> BatchValidationMode {
	if value.is_some_and(|v| js_trim(v).to_lowercase() == "permissive") {
		BatchValidationMode::Permissive
	} else {
		BatchValidationMode::Strict
	}
}

/// `deriveBatchItemIdempotencyKey`: a batch-level `Idempotency-Key` header
/// becomes `<key>:<index>` so a retried batch replays each email through
/// the single-send idempotency; without a header, the email's own
/// `idempotency_key` is used.
pub fn derive_batch_item_idempotency_key(
	header_key: Option<&str>,
	item_key: Option<&str>,
	index: usize,
) -> Option<String> {
	let header = header_key.map(js_trim).unwrap_or_default();
	if !header.is_empty() {
		let suffix = format!(":{index}");
		return Some(format!(
			"{}{suffix}",
			slice16(header, IDEMPOTENCY_KEY_MAX - suffix.len())
		));
	}
	let own = item_key.map(js_trim).unwrap_or_default();
	(!own.is_empty()).then(|| slice16(own, IDEMPOTENCY_KEY_MAX).to_string())
}

/// `toBatchItemError`: only structured (status-carrying) errors are
/// client-facing; anything else is internal (DB, network) and must not
/// leak its message.
pub fn to_batch_item_error(index: usize, error: &SendError) -> BatchItemError {
	let Some(error) = error.structured() else {
		tracing::error!(index, error = %format!("{error:#}"), "Batch email failed");
		return BatchItemError {
			index,
			message: "Email could not be sent".into(),
			why: Some("An internal error occurred while sending this email".into()),
			fix: Some("Retry this email. If it keeps failing, contact support".into()),
			status: Some(500),
		};
	};
	let body = &error.body;
	BatchItemError {
		index,
		message: if body.message.is_empty() {
			"Email could not be sent".into()
		} else {
			body.message.clone()
		},
		why: body.why.clone().filter(|why| !why.is_empty()),
		fix: body.fix.clone().filter(|fix| !fix.is_empty()),
		status: Some(error.status.as_u16()),
	}
}

/// `withIndex`: a per-email failure re-thrown with its index so strict
/// callers know which.
fn with_index(item: &BatchItemError) -> ApiError {
	ApiError::new(
		item.status.unwrap_or(400),
		format!("Email at index {}: {}", item.index, item.message),
	)
	.why(
		item.why
			.clone()
			.unwrap_or_else(|| "One email in the batch failed validation".into()),
	)
	.fix(item.fix.clone().unwrap_or_else(|| {
		"Fix that email and resend the batch, or send with x-batch-validation: permissive to skip invalid emails".into()
	}))
}

/// `mapWithConcurrency`: run `f` over `items` with at most `limit` in
/// flight. Results keep input order; a failure is captured per item rather
/// than aborting the rest. Like the TS workers, the next item starts as
/// soon as any running one finishes.
pub async fn map_with_concurrency<T, R, E, F, Fut>(
	items: Vec<T>,
	limit: usize,
	mut f: F,
) -> Vec<Result<R, E>>
where
	F: FnMut(T) -> Fut,
	Fut: Future<Output = Result<R, E>>,
{
	let limit = limit.min(items.len()).max(1);
	let mut settled: Vec<(usize, Result<R, E>)> = stream::iter(items.into_iter().enumerate())
		.map(|(index, item)| {
			let future = f(item);
			async move { (index, future.await) }
		})
		.buffer_unordered(limit)
		.collect()
		.await;
	settled.sort_by_key(|(index, _)| *index);
	settled.into_iter().map(|(_, result)| result).collect()
}

/// `preflight`: side-effect-free checks run on every email before anything
/// is sent, so a strict batch with one bad email sends nothing. Mirrors the
/// cheap gates at the top of the single-send pipeline (scope, From, outbound
/// guard, sending domain); the full pipeline still runs per email.
async fn preflight(
	state: &AppState,
	emails: &[SendEmailBody],
	ctx: &SendContext,
) -> BTreeMap<usize, BatchItemError> {
	// The key's scope (step 1b) is the same for every email: loaded once,
	// where the TS loaded it per email.
	let scope = match ctx.scope_key_id() {
		Some(scope_key_id) => Some(
			reloop_service::scope::load(&state.db, scope_key_id)
				.await
				.map_err(|e| format!("{e:#}")),
		),
		None => None,
	};

	// Per email: everything up to the domain lookup.
	let checks = emails.iter().map(|email| {
		match &scope {
			Some(Ok(scope)) => check_scope_allows_from(scope, &email.from)?,
			Some(Err(error)) => return Err(SendError::Internal(anyhow::anyhow!(error.clone()))),
			None => {}
		}
		let domain_name = parse_from_address_step1(&email.from)?;
		run_outbound_guard(OutboundInput {
			organization_id: &ctx.organization_id,
			from: &email.from,
			to: Some(&email.to),
			cc: email.cc.as_ref(),
			bcc: email.bcc.as_ref(),
			subject: &email.subject,
			html: email.html.as_deref(),
			text: email.text.as_deref(),
			headers: email.headers.as_ref(),
			reply_to: email.reply_to.as_ref(),
			attachments: email.attachments.as_deref(),
		})?;
		SendResult::Ok(domain_name)
	});
	let checks: Vec<SendResult<String>> = checks.collect();

	// One lookup per sending domain, shared across the batch.
	let mut domains: Vec<&str> = checks
		.iter()
		.filter_map(|check| check.as_deref().ok())
		.collect();
	domains.sort_unstable();
	domains.dedup();
	let domain_results: HashMap<&str, Option<SendError>> =
		join_all(domains.into_iter().map(|domain_name| async move {
			let result =
				verify_domain_auth_step2(&state.db, &ctx.organization_id, domain_name).await;
			(domain_name, result.err())
		}))
		.await
		.into_iter()
		.collect();

	let mut failures = BTreeMap::new();
	for (index, check) in checks.iter().enumerate() {
		let error = match check {
			Err(error) => Some(error),
			Ok(domain_name) => domain_results
				.get(domain_name.as_str())
				.and_then(Option::as_ref),
		};
		if let Some(error) = error {
			failures.insert(index, to_batch_item_error(index, error));
		}
	}
	failures
}

/// `sendBatchController`.
pub async fn send_batch_controller(
	state: &AppState,
	ctx: &SendContext,
	emails: Vec<SendEmailBody>,
	mode: BatchValidationMode,
	idempotency_key: Option<&str>,
) -> SendResult<SendBatchResponse> {
	let requested = emails.len();
	let mut failures = preflight(state, &emails, ctx).await;

	if mode == BatchValidationMode::Strict
		&& let Some(first) = failures.values().next()
	{
		return Err(with_index(first).into());
	}

	let sendable: Vec<(usize, SendEmailBody)> = emails
		.into_iter()
		.enumerate()
		.filter(|(index, _)| !failures.contains_key(index))
		.collect();

	// Strict batches are all-or-nothing on quota: fail before the first send
	// rather than running out halfway. Permissive batches let each email's
	// own reservation decide.
	if mode == BatchValidationMode::Strict {
		let recipient_count = sendable
			.iter()
			.map(|(_, email)| email.recipient_count())
			.sum();
		assert_has_credits_for(&state.db, &ctx.organization_id, recipient_count).await?;
	}

	let indices: Vec<usize> = sendable.iter().map(|(index, _)| *index).collect();
	let settled = map_with_concurrency(
		sendable,
		BATCH_SEND_CONCURRENCY,
		|(index, email)| async move {
			let key = derive_batch_item_idempotency_key(
				idempotency_key,
				email.idempotency_key.as_deref(),
				index,
			);
			send_email_controller(state, ctx, email, key.as_deref()).await
		},
	)
	.await;

	let mut data = Vec::new();
	for (index, result) in indices.into_iter().zip(settled) {
		match result {
			Ok(outcome) => data.push(BatchItem {
				index,
				id: outcome.response.id,
				message_id: outcome.response.message_id,
				status: outcome.response.status,
			}),
			Err(error) => {
				failures.insert(index, to_batch_item_error(index, &error));
			}
		}
	}
	let errors: Vec<BatchItemError> = failures.into_values().collect();

	tracing::info!(
		organization_id = %ctx.organization_id,
		mode = mode.as_str(),
		requested,
		accepted = data.len(),
		failed = errors.len(),
		"Batch send completed"
	);

	// Nothing went out: answer with a real error status instead of a 200
	// with an empty data array.
	if data.is_empty()
		&& let Some(first) = errors.first()
	{
		return Err(with_index(first).into());
	}

	Ok(SendBatchResponse { data, errors })
}

/// Port of `test/batch.test.ts`.
#[cfg(test)]
mod tests {
	use std::{
		sync::{
			Arc,
			atomic::{AtomicUsize, Ordering},
		},
		time::Duration,
	};

	use super::*;

	#[test]
	fn mode_defaults_to_strict() {
		assert_eq!(
			parse_batch_validation_mode(None),
			BatchValidationMode::Strict
		);
		assert_eq!(
			parse_batch_validation_mode(Some("nonsense")),
			BatchValidationMode::Strict
		);
	}

	#[test]
	fn mode_accepts_permissive_case_insensitively() {
		assert_eq!(
			parse_batch_validation_mode(Some(" Permissive ")),
			BatchValidationMode::Permissive
		);
	}

	#[test]
	fn header_key_is_suffixed_with_the_index() {
		assert_eq!(
			derive_batch_item_idempotency_key(Some("batch-1"), Some("ignored"), 3).as_deref(),
			Some("batch-1:3")
		);
	}

	#[test]
	fn falls_back_to_the_emails_own_key() {
		assert_eq!(
			derive_batch_item_idempotency_key(None, Some("order-9"), 0).as_deref(),
			Some("order-9")
		);
	}

	#[test]
	fn no_key_is_none() {
		assert_eq!(derive_batch_item_idempotency_key(Some("  "), None, 0), None);
	}

	#[test]
	fn long_header_keys_still_fit_500_chars_with_the_suffix() {
		let key = derive_batch_item_idempotency_key(Some(&"k".repeat(600)), None, 99).unwrap();
		assert_eq!(key.len(), 500);
		assert!(key.ends_with(":99"));
	}

	#[test]
	fn keeps_structured_errors() {
		let error = SendError::Api(
			ApiError::new(402, "Quota exceeded")
				.why("no credits")
				.fix("upgrade"),
		);
		assert_eq!(
			to_batch_item_error(2, &error),
			BatchItemError {
				index: 2,
				message: "Quota exceeded".into(),
				why: Some("no credits".into()),
				fix: Some("upgrade".into()),
				status: Some(402),
			}
		);
	}

	#[test]
	fn masks_internal_errors() {
		let item = to_batch_item_error(
			0,
			&SendError::Internal(anyhow::anyhow!("connection to db:5432 lost")),
		);
		assert_eq!(item.status, Some(500));
		assert!(!item.message.contains("5432"));
		assert!(!item.why.unwrap().contains("5432"));
		// Signals without a status are internal too.
		let replay = to_batch_item_error(1, &SendError::IdempotentReplay("e1".into()));
		assert_eq!(replay.status, Some(500));
	}

	#[test]
	fn with_index_names_the_email_and_falls_back() {
		let error = with_index(&BatchItemError {
			index: 4,
			message: "Invalid from".into(),
			why: None,
			fix: None,
			status: Some(400),
		});
		assert_eq!(error.status.as_u16(), 400);
		assert_eq!(error.body.message, "Email at index 4: Invalid from");
		assert_eq!(
			error.body.why.as_deref(),
			Some("One email in the batch failed validation")
		);
		assert_eq!(
			error.body.fix.as_deref(),
			Some(
				"Fix that email and resend the batch, or send with x-batch-validation: permissive to skip invalid emails"
			)
		);
	}

	#[tokio::test(start_paused = true)]
	async fn keeps_order_caps_parallelism_captures_rejections() {
		let in_flight = Arc::new(AtomicUsize::new(0));
		let peak = Arc::new(AtomicUsize::new(0));
		let results = map_with_concurrency(vec![1, 2, 3, 4, 5, 6], 2, |n| {
			let in_flight = in_flight.clone();
			let peak = peak.clone();
			async move {
				let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
				peak.fetch_max(now, Ordering::SeqCst);
				tokio::time::sleep(Duration::from_millis(5)).await;
				in_flight.fetch_sub(1, Ordering::SeqCst);
				if n == 4 {
					return Err("boom");
				}
				Ok(n * 10)
			}
		})
		.await;
		assert_eq!(peak.load(Ordering::SeqCst), 2);
		assert_eq!(
			results.iter().map(Result::is_ok).collect::<Vec<_>>(),
			vec![true, true, true, false, true, true]
		);
		assert_eq!(results[5], Ok(60));
	}
}
