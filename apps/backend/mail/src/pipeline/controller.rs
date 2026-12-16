//! `sendEmailController` / `sendReservedEmail`
//! (`routes/mail/send-email/send-email.controllers.ts`): every step of a
//! single send, in the TS order.

use reloop_send::{
	abuse_event::{AbuseMessage, AbuseSource, AbuseSuspected},
	ensure_sending_domain_verified::SendingDomainDnsResult,
	sender_gate::{SenderBlock, find_sender_block},
};
use reloop_service::bus::events;

use super::{SendContext, db};
use crate::{
	compose::{
		finalize::finalize_email_step7,
		log::{CreateLogInput, create_email_log_step4},
		recipient_vars::merge_missing_headers,
		size_gate::{assert_attachments_within_plan, get_org_attachment_limit},
		template::{Recipient, resolve_template_step5},
		transmit::{SentCopy, Step6Input, send_email_step6},
	},
	errors::{self, SendError, SendResult},
	gates::{
		credits::{
			assert_has_credits_for, refund_credits_for_failed_send, reserve_credits_for_send,
		},
		dns_health::check_dns_health_step3,
		domain_age::check_domain_age_daily_cap,
		reputation::assert_reputation_allowed,
	},
	guards::{
		domain::verify_domain_auth_step2,
		duplicate::{DuplicateInput, assert_not_duplicate_burst},
		from_address::{check_api_key_scope_step1b, parse_from_address_step1},
		outbound::{OutboundInput, run_outbound_guard},
		suppressions::check_suppressions_step2b,
	},
	js::{js_trim, now_iso, slice16, to_iso_string},
	models::{HeaderMap, SendEmailBody, SendEmailResponse, SendingDomain},
	spam::{OutboundSpamInput, Severity, check_outbound_spam},
	state::AppState,
	tracking::inject::{inject_custom_tracking_step5c, inject_tracking_step5b},
};

/// The controller's answer: the response, and whether it was an idempotent
/// replay (the route then sets `idempotent-replayed: true`, `onReplay`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOutcome {
	pub response: SendEmailResponse,
	pub replayed: bool,
}

/// Matches the `email_log.idempotency_key` column (varchar 500).
const IDEMPOTENCY_KEY_MAX: usize = 500;

/// `normalizeIdempotencyKey`: trimmed, at most 500 characters, `None` when
/// empty.
pub fn normalize_idempotency_key(value: Option<&str>) -> Option<String> {
	let key = slice16(js_trim(value?), IDEMPOTENCY_KEY_MAX);
	(!key.is_empty()).then(|| key.to_string())
}

/// `findIdempotentSend`: the earlier send holding this key, unless it
/// failed transmission. "failed" is only ever written when KumoMTA
/// injection/transmission did not succeed (step 6) or delivery expired
/// afterwards, i.e. nothing was delivered, so a retry is a fresh send.
async fn find_idempotent_send(
	state: &AppState,
	organization_id: &str,
	idempotency_key: &str,
) -> SendResult<Option<SendEmailResponse>> {
	let Some(row) =
		db::find_by_idempotency_key(&state.db, organization_id, idempotency_key).await?
	else {
		return Ok(None);
	};
	if row.status == "failed" {
		return Ok(None);
	}
	Ok(Some(SendEmailResponse {
		success: true,
		message_id: row.message_id,
		status: row.status,
		timestamp: to_iso_string(row.created_at.and_utc()),
		id: row.id,
	}))
}

/// `releaseFailedIdempotencyKey`: free a key held by a transmission-failed
/// row so this retry can insert a fresh row instead of hitting the
/// `(organization_id, idempotency_key)` unique index. No-op otherwise.
async fn release_failed_idempotency_key(
	state: &AppState,
	organization_id: &str,
	idempotency_key: &str,
) -> SendResult<()> {
	let Some(row) =
		db::find_by_idempotency_key(&state.db, organization_id, idempotency_key).await?
	else {
		return Ok(());
	};
	if row.status != "failed" {
		return Ok(());
	}
	db::clear_idempotency_key(&state.db, &row.id).await?;
	tracing::info!(
		organization_id,
		email_log_id = %row.id,
		"Released idempotency key from transmission-failed send"
	);
	Ok(())
}

/// `sendEmailController({ ...ctx, body, idempotencyKey })`.
pub async fn send_email_controller(
	state: &AppState,
	ctx: &SendContext,
	raw_body: SendEmailBody,
	idempotency_key: Option<&str>,
) -> SendResult<SendOutcome> {
	let organization_id = ctx.organization_id.as_str();
	tracing::debug!(organization_id, from = %raw_body.from, to = ?raw_body.to, "send request");
	tracing::info!(organization_id, "Initiating email send process");

	// ── API key scope ─────────────────────────────────────────────────────
	// A key restricted to certain domains/addresses (api_key_scope) may only
	// send from those; checked before replays, guards or credits. The
	// caller's own key counts, and so does the key an internal service says
	// it acts for (x-reloop-api-key-id). Session/OAuth/plain system sends,
	// and resends that merely inherit the original key id, are not scoped.
	if let Some(scope_key_id) = ctx.scope_key_id() {
		check_api_key_scope_step1b(&state.db, scope_key_id, &raw_body.from).await?;
	}

	// ── Idempotency ───────────────────────────────────────────────────────
	// Header Idempotency-Key wins, body idempotency_key is the fallback.
	// Replays return the original send without reserving credits or
	// re-injecting to KumoMTA. Checked before any side effects.
	let idempotency_key = normalize_idempotency_key(idempotency_key)
		.or_else(|| normalize_idempotency_key(raw_body.idempotency_key.as_deref()));
	if let Some(key) = idempotency_key.as_deref() {
		if let Some(replay) = find_idempotent_send(state, organization_id, key).await? {
			tracing::info!(
				organization_id,
				email_log_id = %replay.id,
				"Idempotent replay — returning original send"
			);
			return Ok(SendOutcome {
				response: replay,
				replayed: true,
			});
		}
		// Previous attempt with this key failed transmission: free the key
		// so this retry inserts a fresh row.
		release_failed_idempotency_key(state, organization_id, key).await?;
	}

	// ── Suspension + duplicate burst guards ─────────────────────────────
	// Suspended org (admin spam block) → 403. Duplicate next (identical
	// re-send within 10 min, or >3/min to the same address → 429). Both run
	// before credits/log/KumoMTA. The per-domain reputation pause is checked
	// once the From domain resolves, below.
	if let Some(SenderBlock::OrganizationStatus { status }) =
		find_sender_block(&state.db, organization_id, None).await?
	{
		return Err(errors::organization_suspended(&status).into());
	}
	let duplicate_guard = assert_not_duplicate_burst(
		&state.redis,
		DuplicateInput {
			organization_id,
			from: &raw_body.from,
			to: Some(&raw_body.to),
			cc: raw_body.cc.as_ref(),
			bcc: raw_body.bcc.as_ref(),
			subject: &raw_body.subject,
			html: raw_body.html.as_deref(),
			text: raw_body.text.as_deref(),
			template: raw_body.template.as_ref(),
			attachments: raw_body.attachments.as_deref(),
			thread_id: raw_body.thread_id.as_deref(),
			scheduled_at: raw_body.scheduled_at.as_deref(),
			idempotency_key: idempotency_key.as_deref(),
		},
	)
	.await?;

	// If anything below fails before KumoMTA accepts the message, forget the
	// fingerprint so the user's retry isn't rejected as a "duplicate".
	let mut injected = false;
	let result = guarded_send(
		state,
		ctx,
		raw_body,
		idempotency_key.as_deref(),
		&mut injected,
	)
	.await;
	if result.is_err() && !injected {
		duplicate_guard.release(&state.redis).await;
	}
	result
}

/// The body of the TS `try` that releases the duplicate guard on failure.
async fn guarded_send(
	state: &AppState,
	ctx: &SendContext,
	raw_body: SendEmailBody,
	idempotency_key: Option<&str>,
	injected: &mut bool,
) -> SendResult<SendOutcome> {
	let organization_id = ctx.organization_id.as_str();

	// ── Plan size gate ──────────────────────────────────────────────────
	// Fail fast on per-plan attachment limits before credits are reserved,
	// logs created, or KumoMTA is hit.
	let limit = get_org_attachment_limit(&state.db, organization_id).await?;
	assert_attachments_within_plan(
		raw_body.attachments.as_deref(),
		limit.max_attachment_bytes,
		&limit.plan_id,
	)?;

	// Fail closed before DNS/log/Kumo work when the monthly meter is empty.
	assert_has_credits_for(&state.db, organization_id, raw_body.recipient_count()).await?;

	// ── Outbound content security ─────────────────────────────────────────
	// Runs before any log or KumoMTA work so phishing/spam payloads are
	// rejected at the API boundary and never touch the mail queue.
	let sanitized_headers = run_outbound_guard(OutboundInput {
		organization_id,
		from: &raw_body.from,
		to: Some(&raw_body.to),
		cc: raw_body.cc.as_ref(),
		bcc: raw_body.bcc.as_ref(),
		subject: &raw_body.subject,
		html: raw_body.html.as_deref(),
		text: raw_body.text.as_deref(),
		headers: raw_body.headers.as_ref(),
		reply_to: raw_body.reply_to.as_ref(),
		attachments: raw_body.attachments.as_deref(),
	})?;
	// Swap in the sanitized headers (CRLF-clean, reserved names stripped).
	let body = SendEmailBody {
		headers: Some(sanitized_headers),
		..raw_body
	};
	tracing::info!(subject = %body.subject, "Outbound guard passed");
	tracing::debug!(from = %body.from, "Outbound guard passed");

	let domain_name = parse_from_address_step1(&body.from)?;

	let mut current_domain =
		verify_domain_auth_step2(&state.db, organization_id, &domain_name).await?;

	// ── Reputation: this domain is paused → 403 with cooldown ─────────
	// Per sending domain, so one domain's bounces don't stop the others.
	assert_reputation_allowed(&state.db, organization_id, &current_domain.id, &domain_name).await?;

	// ── Global suppression list check ─────────────────────────────────
	// Before log creation so suppressed sends are never logged or billed.
	// Platform-global: an email suppressed in ANY org is blocked here too.
	let (body, suppressed) = check_suppressions_step2b(
		&state.db,
		organization_id,
		body,
		ctx.user_id.as_deref(),
		ctx.api_key_id.as_deref(),
	)
	.await?;
	if !suppressed.is_empty() {
		tracing::warn!(
			organization_id,
			"Removed {} suppressed recipient(s) before send",
			suppressed.len()
		);
		tracing::debug!(
			suppressed = ?suppressed.iter().map(|s| s.email.as_str()).collect::<Vec<_>>(),
			"Suppressed recipients"
		);
	}

	let abuse = check_outbound_spam(
		state,
		OutboundSpamInput {
			organization_id,
			from: &body.from,
			to: &body.to,
			cc: body.cc.as_ref(),
			bcc: body.bcc.as_ref(),
			subject: &body.subject,
			text: body.text.as_deref(),
			html: body.html.as_deref(),
		},
	)
	.await?;
	let event = AbuseSuspected::from_scan(
		AbuseMessage {
			organization_id,
			from_email: &body.from,
			subject: &body.subject,
			recipient_count: body.recipient_count(),
			text: body.text.as_deref(),
			html: body.html.as_deref(),
			source: AbuseSource::Api,
			timestamp: now_iso(),
		},
		&abuse.result,
	);
	if let Some(event) = event {
		if abuse.result.strong_evidence {
			tracing::warn!(
				organization_id,
				evidence = ?abuse.result.evidence,
				"Strong phishing evidence: send blocked"
			);
		}
		if let Err(error) = state.bus.publish(events::ABUSE_SUSPECTED, &event).await {
			tracing::warn!(
				organization_id,
				error = %format!("{error:#}"),
				"Failed to publish abuse.suspected event"
			);
		}
	}
	if abuse.severity == Severity::High {
		return Err(errors::abuse_blocked(&abuse.reasons).into());
	}

	let dns = check_dns_health_step3(state, &current_domain.id, organization_id).await?;
	dns_result_to_error(dns, &domain_name)?;

	// The live check just confirmed the records. The row loaded in step 2
	// may still say unverified if DNS was fixed after the last stored check.
	current_domain.system_verified = true;
	current_domain.status = "active".to_string();
	current_domain.is_tracking_domain =
		current_domain.is_click_tracking_enabled || current_domain.is_open_tracking_enabled;

	// ── Domain-age initial daily cap (all packages) ───────────────────────
	// 0–1d:20, 2–3d:50, 4–7d:100, 8–14d:250, 15–30d:500, 30+d:dynamic
	let recipient_count = body.recipient_count();
	let age_check = check_domain_age_daily_cap(state, &current_domain, recipient_count).await?;
	if !age_check.allowed
		&& let Some(cap) = age_check.cap
	{
		return Err(errors::domain_age_daily_cap_exceeded(
			&domain_name,
			age_check.age_days,
			cap,
			age_check.sent_today,
			recipient_count,
		)
		.into());
	}

	// Reserve monthly + daily quota under a row lock so concurrent API/SMTP
	// senders cannot all pass a stale remaining-balance check.
	let reservation =
		reserve_credits_for_send(&state.db, organization_id, body.recipient_count()).await?;

	let sent = send_reserved_email(
		state,
		ctx,
		body,
		&current_domain,
		limit.max_attachment_bytes,
		&limit.plan_id,
		idempotency_key,
		reservation.as_ref().map_or(0, |r| r.from_prepaid),
		injected,
	)
	.await;
	let error = match sent {
		Ok(response) => {
			return Ok(SendOutcome {
				response,
				replayed: false,
			});
		}
		Err(error) => error,
	};

	// KumoMTA may have queued it (see recordTransmissionFailure): keep the
	// credits and the duplicate-guard fingerprint as for a send.
	if error.is_transmission_outcome_unknown() {
		*injected = true;
	}
	// Lost the concurrent same-key race: the winner already sent. The
	// reservation is refunded (nothing injected), then the winner's response
	// is returned instead of an error.
	let mut refunded = false;
	if matches!(error, SendError::IdempotentReplay(_)) {
		if !*injected {
			refund_credits_for_failed_send(&state.db, reservation.as_ref()).await?;
			refunded = true;
		}
		if let Some(key) = idempotency_key
			&& let Some(replay) = find_idempotent_send(state, organization_id, key).await?
		{
			tracing::info!(
				organization_id,
				email_log_id = %replay.id,
				"Idempotent race lost — returning winner send"
			);
			return Ok(SendOutcome {
				response: replay,
				replayed: false,
			});
		}
	}
	if !*injected {
		// Already refunded in the replay branch when the winner wasn't found.
		if !refunded {
			refund_credits_for_failed_send(&state.db, reservation.as_ref()).await?;
		}
	} else {
		tracing::error!(
			organization_id,
			error = %format!("{error:#}"),
			"Kumo may have accepted the message but post-inject work failed; credits kept"
		);
	}
	Err(error)
}

/// Step 3's answer as the error the TS threw for it.
fn dns_result_to_error(result: SendingDomainDnsResult, domain_name: &str) -> Result<(), SendError> {
	let error = match result {
		SendingDomainDnsResult::Ok => return Ok(()),
		SendingDomainDnsResult::NotFound => errors::domain_not_found(domain_name),
		SendingDomainDnsResult::Blocked { message } => {
			errors::domain_blocked(domain_name, message.as_deref())
		}
		SendingDomainDnsResult::Suspended => errors::domain_suspended(domain_name),
		SendingDomainDnsResult::SendingDisabled => errors::sending_disabled(domain_name),
		SendingDomainDnsResult::LookupFailed { .. } => errors::dns_lookup_failed(domain_name),
		SendingDomainDnsResult::Unverified { reason, .. } => {
			errors::dns_health_error(domain_name, &reason)
		}
	};
	Err(error.into())
}

/// `sendReservedEmail`: thread headers, log row, template, tracking,
/// KumoMTA, finalize. Sets `injected` once KumoMTA accepted the message
/// (`onInjected`).
#[allow(clippy::too_many_arguments)]
async fn send_reserved_email(
	state: &AppState,
	ctx: &SendContext,
	mut body: SendEmailBody,
	current_domain: &SendingDomain,
	max_attachment_bytes: i64,
	plan_id: &str,
	idempotency_key: Option<&str>,
	prepaid_charged: i64,
	injected: &mut bool,
) -> SendResult<SendEmailResponse> {
	let organization_id = ctx.organization_id.as_str();

	// ── Reply threading ───────────────────────────────────────────
	// A thread ID (thr_...) names the conversation's root Message-ID, which
	// is enough for every client to thread the reply. Headers the caller
	// sets explicitly win.
	if let Some(root) = body
		.thread_id
		.as_deref()
		.and_then(reloop_mailstore::ids::thread_root_message_id)
	{
		body.headers = Some(merge_thread_headers(&root, body.headers.take()));
	}

	let email_log_id = create_email_log_step4(
		&state.db,
		CreateLogInput {
			organization_id,
			domain_id: &current_domain.id,
			smtp_provider_id: current_domain.smtp_provider_id.as_deref(),
			body: &body,
			api_key_id: ctx.api_key_id.as_deref(),
			user_id: ctx.user_id.as_deref(),
			idempotency_key,
		},
	)
	.await?;

	let resolved = resolve_template_step5(
		state,
		organization_id,
		body.template.as_ref(),
		&body.subject,
		body.html.as_deref(),
		body.text.as_deref(),
		Some(Recipient {
			from: &body.from,
			to: &body.to,
			reply_to: body.reply_to.as_ref(),
		}),
	)
	.await?;
	// One-click unsubscribe (Gmail/Yahoo) for emails with an unsubscribe
	// link, unless the caller set their own List-Unsubscribe.
	body.headers = merge_missing_headers(body.headers.take(), &resolved.recipient_headers);

	// Step 5b/c: rewrite links and inject the open pixel per the domain's
	// tracking flags.
	let is_domain_verified = current_domain.system_verified && current_domain.status == "active";
	let has_custom_tracking = is_domain_verified
		&& current_domain.is_tracking_domain
		&& !current_domain.tracking_subdomain.is_empty()
		&& (current_domain.is_click_tracking_enabled || current_domain.is_open_tracking_enabled);
	let tracked_html = if has_custom_tracking {
		inject_custom_tracking_step5c(
			&state.config,
			resolved.final_html.as_deref(),
			&email_log_id,
			current_domain.is_click_tracking_enabled,
			current_domain.is_open_tracking_enabled,
			&format!(
				"{}.{}",
				current_domain.tracking_subdomain, current_domain.domain
			),
		)
	} else {
		inject_tracking_step5b(
			&state.config,
			resolved.final_html.as_deref(),
			&email_log_id,
			current_domain.is_click_tracking_enabled,
			current_domain.is_open_tracking_enabled,
		)
	};

	let tls_mode = if current_domain.tls.is_empty() {
		"opportunistic"
	} else {
		current_domain.tls.as_str()
	};
	let result = send_email_step6(
		state,
		Step6Input {
			body: &body,
			final_subject: &resolved.final_subject,
			final_html: tracked_html.as_deref(),
			final_text: resolved.final_text.as_deref(),
			// The sender's Sent-folder copy shows what they wrote, without the
			// tracking pixel or rewritten links.
			sent_copy: Some(SentCopy {
				html: resolved.final_html.clone(),
			}),
			organization_id,
			domain_id: &current_domain.id,
			email_log_id: &email_log_id,
			api_key: &ctx.api_key,
			tls_mode,
			cookie: ctx.cookie.as_deref(),
			request_api_key: ctx.request_api_key.as_deref(),
			user_id: ctx.user_id.as_deref(),
			use_internal_inject: ctx.use_internal_inject,
			max_attachment_bytes: Some(max_attachment_bytes),
			plan_id: Some(plan_id),
		},
	)
	.await?;
	*injected = true;

	let response = finalize_email_step7(
		state,
		&email_log_id,
		&result,
		organization_id,
		&body,
		prepaid_charged,
	)
	.await?;

	tracing::info!(
		email_log_id = %email_log_id,
		message_id = %response.message_id,
		organization_id,
		"Email process completed successfully"
	);
	Ok(response)
}

/// `{ "In-Reply-To": root, References: root, ...(body.headers || {}) }`.
fn merge_thread_headers(root: &str, headers: Option<HeaderMap>) -> HeaderMap {
	let mut merged = HeaderMap(vec![
		("In-Reply-To".to_string(), root.to_string()),
		("References".to_string(), root.to_string()),
	]);
	for (name, value) in headers.unwrap_or_default().0 {
		merged.set(&name, value);
	}
	merged
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn idempotency_key_is_trimmed_and_capped() {
		assert_eq!(normalize_idempotency_key(None), None);
		assert_eq!(normalize_idempotency_key(Some("   ")), None);
		assert_eq!(
			normalize_idempotency_key(Some("  order-1 ")).as_deref(),
			Some("order-1")
		);
		let long = "k".repeat(600);
		assert_eq!(
			normalize_idempotency_key(Some(&long)).map(|k| k.len()),
			Some(500)
		);
	}

	#[test]
	fn thread_headers_come_first_and_caller_headers_win() {
		let merged = merge_thread_headers(
			"<root@x>",
			Some(HeaderMap(vec![
				("X-A".into(), "1".into()),
				("References".into(), "<mine@x>".into()),
			])),
		);
		assert_eq!(
			merged.0,
			vec![
				("In-Reply-To".to_string(), "<root@x>".to_string()),
				("References".to_string(), "<mine@x>".to_string()),
				("X-A".to_string(), "1".to_string()),
			]
		);
		assert_eq!(merge_thread_headers("<r@x>", None).0.len(), 2);
	}

	#[test]
	fn dns_results_map_to_the_ts_errors() {
		let status = |r| {
			dns_result_to_error(r, "example.com")
				.unwrap_err()
				.into_api_error()
		};
		assert!(dns_result_to_error(SendingDomainDnsResult::Ok, "example.com").is_ok());
		assert_eq!(
			status(SendingDomainDnsResult::NotFound).body.message,
			errors::domain_not_found("example.com").body.message
		);
		assert_eq!(
			status(SendingDomainDnsResult::LookupFailed { missing: vec![] })
				.body
				.message,
			errors::dns_lookup_failed("example.com").body.message
		);
		let unverified = status(SendingDomainDnsResult::Unverified {
			missing: vec!["DKIM".into()],
			reason: "Your DKIM record is missing or incorrect".into(),
		});
		assert_eq!(
			unverified.body.why,
			errors::dns_health_error("example.com", "Your DKIM record is missing or incorrect")
				.body
				.why
		);
	}
}
