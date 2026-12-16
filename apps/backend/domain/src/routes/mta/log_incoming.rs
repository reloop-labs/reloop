//! `POST /v1/log-incoming` (TS: `routes/kumomta/log-incoming/*`).
//! Hidden. `authKey`. Audit `audit::EMAIL_SENT`.
//!
//! KumoMTA calls this for every SMTP submission before queueing it: the
//! send gates the mail API runs (API key scope, live DNS, size, sender
//! gate, content guard (`SMTP_CONTENT_GUARD`), spam and phishing,
//! domain-age cap, credits) and the
//! `email_log` row, returned with the tracking settings the policy applies.

use std::{collections::HashSet, sync::LazyLock};

use axum::{
	extract::State,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use rand::RngExt;
use regex::Regex;
use reloop_send::{
	abuse_event::{AbuseMessage, AbuseSource, AbuseSuspected},
	content_guard::{assert_display_name_not_spoofed, assert_urls_not_blocked},
	domain_age_cap::{DomainAgeInput, check_domain_age_daily_cap},
	ensure_sending_domain_verified::{SendingDomainDnsResult, ensure_sending_domain_verified},
	html_to_text::html_to_text,
	outbound_abuse::OutboundAbuseSeverity,
	reserve_send_credits::{
		CreditReservation, DenyReason, ReserveDecision, refund_send_credits, reserve_send_credits,
	},
	sender_gate::{SenderBlock, find_sender_block},
	spam_check::{SpamCheckDeps, SpamCheckInput, check_outbound_spam},
	undeliverable::{extract_recipient_domain, find_undeliverable_recipient},
};
use reloop_service::{
	ApiError, ApiResult,
	auth::AuthKey,
	billing::{SELF_HOSTED_MAX_ATTACHMENT_BYTES, is_self_hosted, iso, now_millis},
	bus::events,
	scope,
};
use serde_json::json;

use super::{
	db::{self, LogDomain, NewEmailLog},
	mailparser::{simple_parser, spam_js::slice16},
	models::{LogIncomingBody, LogIncomingResponse},
};
use crate::{
	audit::{self, RequestInfo},
	errors::kumomta,
	extract::{ElysiaBody, body_as, clean_to_schema},
	shared::smtp_recipients::unique_bare_emails,
	state::AppState,
};

/// The `fetch` the TS spam check used for Rspamd.
static HTTP: LazyLock<reqwest::Client> =
	LazyLock::new(|| reloop_service::http::client().expect("HTTP client builds"));

/// `/<([^>]+)>/`.
static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^>]+)>").expect("valid regex"));

/// `organization_plan.max_attachment_bytes` when the org has no plan row
/// (`1 * 1024 * 1024`).
const DEFAULT_DECODED_LIMIT: i64 = 1024 * 1024;

/// The body schema's properties, in order.
const LOG_INCOMING_KEYS: &[&str] = &[
	"domainName",
	"messageId",
	"providerMessageId",
	"fromEmail",
	"headerFromEmail",
	"toEmails",
	"subject",
	"textBody",
	"htmlBody",
	"rawMessage",
	"size",
	"generatePlainText",
];

/// Log Incoming Email
///
/// Log incoming SMTP email into the DB, returning the new email log ID.
pub async fn log_incoming(
	State(state): State<AppState>,
	AuthKey(ctx): AuthKey,
	request: RequestInfo,
	ElysiaBody(parsed): ElysiaBody,
) -> Response {
	let raw = parsed.to_value();
	let body = match body_as::<LogIncomingBody>(&parsed, false) {
		Ok(body) => body,
		Err(error) => {
			// Elysia ran this route's `afterResponse` hook for a body that
			// failed validation too, before `authKey` had resolved anyone.
			audit::publish_unauthenticated(
				&state,
				&request,
				Some(&raw),
				&audit::EMAIL_SENT,
				error.status.as_u16(),
			);
			return error.into_response();
		}
	};
	let raw = clean_to_schema(&raw, LOG_INCOMING_KEYS);
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let user_id = Some(ctx.user_id.as_str()).filter(|id| !id.is_empty());
	let apikey_id = ctx.api_key_id.as_deref().filter(|id| !id.is_empty());
	let result = log_incoming_controller(&state, &body, &organization_id, user_id, apikey_id).await;
	audit::respond(
		&state,
		&ctx,
		&request,
		Some(&raw),
		&audit::EMAIL_SENT,
		StatusCode::OK,
		result,
	)
}

/// `bareAddress`: bare lowercase address from `"<a@b.com>"`,
/// `"Name <a@b.com>"` or `"a@b.com"`.
pub fn bare_address(value: Option<&str>) -> Option<String> {
	let value = value.filter(|v| !v.is_empty())?;
	let inner = ANGLE
		.captures(value)
		.and_then(|c| c.get(1))
		.map_or(value, |m| m.as_str());
	let address = scope::js_trim(inner).to_lowercase();
	address.contains('@').then_some(address)
}

/// `` `msg_${Date.now()}_${Math.random().toString(36).substring(2, 9)}` ``:
/// the internal unique `message_id`, never the client Message-ID.
pub fn internal_message_id() -> String {
	const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
	let mut rng = rand::rng();
	let suffix: String = (0..7)
		.map(|_| DIGITS[rng.random_range(0..DIGITS.len())] as char)
		.collect();
	format!("msg_{}_{suffix}", chrono::Utc::now().timestamp_millis())
}

/// `eml_<cuid2>` (`createEmailLogId`).
pub fn new_email_log_id() -> String {
	format!("eml_{}", cuid2::create_id())
}

/// `Math.floor(decodedLimit * 1.5)`: on-wire MIME inflates ~37% via base64
/// and boundaries.
pub fn wire_limit(decoded_limit: i64) -> f64 {
	(decoded_limit as f64 * 1.5).floor()
}

/// The response for a log row of this domain (tracking settings).
pub fn tracking_response(
	id: String,
	domain: &LogDomain,
	plain_text: Option<String>,
) -> LogIncomingResponse {
	let is_verified = domain.system_verified && domain.status == "active";
	let has_custom_tracking = is_verified
		&& domain.is_tracking_domain
		&& !domain.tracking_subdomain.is_empty()
		&& (domain.is_click_tracking_enabled || domain.is_open_tracking_enabled);
	LogIncomingResponse {
		id,
		tracking_domain: has_custom_tracking
			.then(|| format!("{}.{}", domain.tracking_subdomain, domain.domain)),
		click_tracking: domain.is_click_tracking_enabled,
		open_tracking: domain.is_open_tracking_enabled,
		tls: domain
			.tls
			.clone()
			.unwrap_or_else(|| "opportunistic".to_string()),
		plain_text,
	}
}

/// The From header as `"Name <address>"` (or the bare address) for the
/// display-name checks; `None` without an address.
pub fn smtp_header_from(name: Option<&str>, address: Option<&str>) -> Option<String> {
	let address = address.map(scope::js_trim).filter(|a| !a.is_empty())?;
	let name = name
		.map(|n| n.replace(['\r', '\n', '<', '>'], " "))
		.map(|n| scope::js_trim(&n).to_string())
		.filter(|n| !n.is_empty());
	Some(match name {
		Some(name) => format!("{name} <{address}>"),
		None => address.to_string(),
	})
}

/// `SMTP_CONTENT_GUARD`: what the SMTP path does when the API's content
/// guard (display-name brand spoof, URL shortener / domain blocklist)
/// fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentGuardMode {
	/// Log only (default): SMTP mail was not held to the guard before.
	Shadow,
	/// Reject like the API (`550 5.7.1`).
	Enforce,
}

impl ContentGuardMode {
	pub fn parse(raw: Option<&str>) -> Self {
		match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
			Some("enforce" | "true" | "on") => Self::Enforce,
			_ => Self::Shadow,
		}
	}
}

static SMTP_CONTENT_GUARD: LazyLock<ContentGuardMode> =
	LazyLock::new(|| ContentGuardMode::parse(std::env::var("SMTP_CONTENT_GUARD").ok().as_deref()));

/// The API's content guard on an SMTP message, as a policy rejection.
pub fn smtp_content_guard(
	header_from: Option<&str>,
	html_body: &str,
	text_body: &str,
) -> Result<(), ApiError> {
	if let Some(header_from) = header_from {
		assert_display_name_not_spoofed(header_from).map_err(as_policy_rejection)?;
	}
	assert_urls_not_blocked(Some(html_body), Some(text_body)).map_err(as_policy_rejection)
}

/// A content-guard error as an SMTP policy rejection: same texts, 403
/// (the policy maps 400 to "5.1.1 invalid recipient").
fn as_policy_rejection(error: ApiError) -> ApiError {
	let mut rejection = ApiError::new(403, error.body.message.clone());
	if let Some(why) = error.body.why.clone() {
		rejection = rejection.why(why);
	}
	if let Some(fix) = error.body.fix.clone() {
		rejection = rejection.fix(fix);
	}
	rejection
}

fn no_envelope_recipients() -> ApiError {
	ApiError::new(400, "No envelope recipients")
		.why("SMTP quota is charged per envelope recipient. This message has none.")
		.fix("Provide at least one RCPT TO address")
}

fn dns_lookup_failed(domain_name: &str) -> ApiError {
	let detail = format!(
		"Email was not sent. DNS for {domain_name} could not be checked just now, so the message was not accepted."
	);
	ApiError::new(503, detail.clone()).why(detail).fix(
		"Retry in a moment. If this keeps happening, confirm the domain's DNS records are still published.",
	)
}

/// `logIncomingController`.
pub async fn log_incoming_controller(
	state: &AppState,
	body: &LogIncomingBody,
	organization_id: &str,
	user_id: Option<&str>,
	apikey_id: Option<&str>,
) -> ApiResult<LogIncomingResponse> {
	let mut text_body = body.text_body.clone().unwrap_or_default();
	let mut html_body = body.html_body.clone().unwrap_or_default();
	let mut subject = if body.subject.is_empty() {
		"No Subject".to_string()
	} else {
		body.subject.clone()
	};
	let mut parsed_from_email: Option<String> = None;
	let mut parsed_from_name: Option<String> = None;

	if let Some(raw_message) = body.raw_message.as_deref().filter(|r| !r.is_empty()) {
		tracing::info!(
			"[LOG-INCOMING] Parsing rawMessage (length: {})",
			slice16_len(raw_message)
		);
		match simple_parser(raw_message) {
			Ok(parsed) => {
				tracing::info!(
					"[LOG-INCOMING] Parsed rawMessage (text: {}, html: {})",
					!parsed.text.is_empty(),
					!parsed.html.is_empty()
				);
				text_body = parsed.text;
				html_body = parsed.html;
				if !parsed.subject.is_empty() {
					subject = parsed.subject;
				}
				parsed_from_email = Some(parsed.from_address).filter(|a| !a.is_empty());
				parsed_from_name = Some(parsed.from_name).filter(|n| !n.is_empty());
			}
			Err(error) => {
				tracing::error!("[LOG-INCOMING] mailparser error: {error}");
			}
		}
	}

	// A key restricted to certain domains/addresses (api_key_scope) may only
	// send from those. Check the envelope sender and the From header: the
	// SMTP policy only requires them to share a domain, not an address. Runs
	// before any side effects (log row, credits).
	if let Some(apikey_id) = apikey_id {
		let header_from = body
			.header_from_email
			.as_deref()
			.or(parsed_from_email.as_deref());
		let mut seen = HashSet::new();
		let senders: Vec<String> = [Some(body.from_email.as_str()), header_from]
			.into_iter()
			.filter_map(bare_address)
			.filter(|address| seen.insert(address.clone()))
			.collect();
		if !senders.is_empty() {
			let key_scope = scope::load(&state.db, apikey_id)
				.await
				.map_err(ApiError::internal)?;
			for address in &senders {
				if !key_scope.allows_address(address) {
					tracing::warn!("[LOG-INCOMING] API key scope refused sender {address}");
					return Err(kumomta::api_key_address_not_allowed(address));
				}
			}
		}
	}

	// HTML-only SMTP submission: hand back the text/plain part for the
	// policy to add, from the same converter API sends use. Converted before
	// tracking injection, so links keep their real targets.
	let plain_text = if body.generate_plain_text == Some(true) && !html_body.is_empty() {
		Some(html_to_text(&html_body).map_err(|_| ApiError::internal("Failed to parse HTML"))?)
			.filter(|text| !text.is_empty())
	} else {
		None
	};

	tracing::info!(
		"[LOG-INCOMING] Querying domain: {} (Org: {organization_id})",
		body.domain_name
	);
	let domain_record = db::log_domain(&state.db, &body.domain_name, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let Some(domain_record) = domain_record else {
		tracing::warn!(
			"[LOG-INCOMING] Domain NOT FOUND: {} (Org: {organization_id})",
			body.domain_name
		);
		return Err(kumomta::domain_not_found(&body.domain_name));
	};

	// Live DNS check. A stored "active" status is not enough if the customer
	// removed SPF, DKIM, DMARC, or other required records after verification.
	let dns =
		ensure_sending_domain_verified(&state.db, &state.dns, &domain_record.id, organization_id)
			.await
			.map_err(ApiError::internal)?;
	if dns != SendingDomainDnsResult::Ok {
		tracing::warn!(
			"[LOG-INCOMING] Domain DNS not verified: {} ({})",
			body.domain_name,
			dns_code(&dns)
		);
		return Err(match dns {
			SendingDomainDnsResult::NotFound => kumomta::domain_not_found(&body.domain_name),
			SendingDomainDnsResult::Blocked { message } => {
				kumomta::domain_blocked(&body.domain_name, message.as_deref())
			}
			SendingDomainDnsResult::LookupFailed { .. } => dns_lookup_failed(&body.domain_name),
			SendingDomainDnsResult::Unverified { reason, .. } => {
				kumomta::domain_dns_not_verified(&body.domain_name, &reason)
			}
			_ => kumomta::domain_not_active(&body.domain_name),
		});
	}

	let final_org_id = if organization_id.is_empty() {
		domain_record.organization_id.clone()
	} else {
		organization_id.to_string()
	};

	// Idempotency is per Kumo queue entry (providerMessageId = msg:id()),
	// not per RFC Message-ID. Clients (e.g. Coolify) reuse the same
	// Message-ID across recipients/retries: each SMTP transaction gets its
	// own email_log row so the second recipient is not rejected with 409.
	// Same queue entry retrying returns the existing row instead of
	// inserting.
	if let Some(provider_message_id) = body
		.provider_message_id
		.as_deref()
		.filter(|p| !p.is_empty())
	{
		let retry_log =
			db::email_log_by_provider_message_id(&state.db, provider_message_id, &final_org_id)
				.await
				.map_err(ApiError::internal)?;
		if let Some(retry_id) = retry_log {
			tracing::info!(
				"[LOG-INCOMING] Duplicate providerMessageId {provider_message_id} — returning existing {retry_id}"
			);
			return Ok(tracking_response(retry_id, &domain_record, plain_text));
		}
	}

	let to_emails = unique_bare_emails(&body.to_emails);
	if to_emails.is_empty() {
		return Err(no_envelope_recipients());
	}

	// Reserved documentation/testing domains (example.com, .test, .invalid,
	// .example, .localhost) never accept mail: reject before quota, DNS, or
	// log work so the SMTP layer can surface a permanent 550 5.1.1 error.
	let recipients: Vec<&str> = to_emails.iter().map(String::as_str).collect();
	if let Some(undeliverable) = find_undeliverable_recipient(&recipients) {
		let blocked_domain = extract_recipient_domain(undeliverable);
		return Err(kumomta::undeliverable_recipient_domain(
			undeliverable,
			&blocked_domain,
		));
	}

	let header_from = smtp_header_from(
		parsed_from_name.as_deref(),
		parsed_from_email
			.as_deref()
			.or(body.header_from_email.as_deref()),
	);

	// Plan size gate (mirrors REST send-email size-gate).
	// organization_plan.max_attachment_bytes is the decoded cap per send
	// (free 1 MB, paid 5 MB). body.size is on-wire MIME, which inflates ~37%
	// via base64 + boundaries, so allow 1.5x headroom before rejecting.
	// Keeps tiers proportional (free ~1.5 MB wire, paid ~7.5 MB wire) while
	// staying under the KumoMTA 15 MB transport ceiling.
	let plan_row = if is_self_hosted() {
		Some((SELF_HOSTED_MAX_ATTACHMENT_BYTES, "self-hosted".to_string()))
	} else {
		db::plan_attachment_limit(&state.db, organization_id)
			.await
			.map_err(ApiError::internal)?
	};
	let decoded_limit = plan_row
		.as_ref()
		.map_or(DEFAULT_DECODED_LIMIT, |(bytes, _)| *bytes);
	if body.size > wire_limit(decoded_limit) {
		return Err(kumomta::message_too_large(
			body.size as i64,
			decoded_limit,
			plan_row.as_ref().map_or("free", |(_, plan)| plan.as_str()),
		));
	}

	// Sender gate: admin suspension or this domain's reputation pause. The
	// mail API checks these itself; SMTP submissions only pass here.
	let sender_block = find_sender_block(&state.db, &final_org_id, Some(&domain_record.id))
		.await
		.map_err(ApiError::internal)?;
	match sender_block {
		Some(SenderBlock::OrganizationStatus { status }) => {
			return Err(kumomta::organization_suspended(&status));
		}
		Some(SenderBlock::SendingBlock(block)) => {
			return Err(kumomta::sending_paused(
				block.domain_name.as_deref().unwrap_or(&body.domain_name),
				&block.reason,
				block.retry_after_seconds,
			));
		}
		None => {}
	}

	// Content guard the mail API runs on every send (`run_outbound_guard`):
	// no third-party brand in the From display name, no URL shorteners or
	// blocklisted link domains. After the size and sender gates, so those
	// keep their own rejections. Rolled out behind `SMTP_CONTENT_GUARD`
	// (SMTP mail was never held to it): `enforce` rejects with the API's
	// texts as 403 (5.7.1), the default `shadow` only logs.
	if let Err(rejection) = smtp_content_guard(header_from.as_deref(), &html_body, &text_body) {
		match *SMTP_CONTENT_GUARD {
			ContentGuardMode::Enforce => return Err(rejection),
			ContentGuardMode::Shadow => tracing::warn!(
				organization_id = %final_org_id,
				reason = %rejection.body.message,
				"[LOG-INCOMING] Content guard would reject (shadow mode)"
			),
		}
	}

	let abuse = check_outbound_spam(
		&SpamCheckInput {
			organization_id: Some(&final_org_id),
			from: Some(&body.from_email),
			to: recipients.clone(),
			subject: Some(&subject),
			text: Some(&text_body),
			html: Some(&html_body),
			raw_message: body.raw_message.as_deref(),
			header_from: header_from.as_deref(),
			..SpamCheckInput::default()
		},
		SpamCheckDeps::new(&HTTP),
	)
	.await;
	let payload = AbuseSuspected::from_scan(
		AbuseMessage {
			organization_id: &final_org_id,
			from_email: &body.from_email,
			subject: &subject,
			recipient_count: to_emails.len() as i64,
			text: Some(&text_body),
			html: Some(&html_body),
			source: AbuseSource::Smtp,
			timestamp: iso(now_millis()),
		},
		&abuse,
	);
	if let Some(payload) = payload {
		if abuse.strong_evidence {
			tracing::warn!(
				organization_id = %final_org_id,
				evidence = ?abuse.evidence,
				"[LOG-INCOMING] Strong phishing evidence: message rejected"
			);
		}
		if let Err(error) = state.bus.publish(events::ABUSE_SUSPECTED, &payload).await {
			tracing::warn!("[LOG-INCOMING] Failed to publish abuse.suspected: {error:#}");
		}
	}
	if abuse.severity == OutboundAbuseSeverity::High {
		return Err(kumomta::abuse_blocked(&abuse.reasons));
	}

	let recipient_count = to_emails.len() as i64;

	// Domain-age initial daily cap (all packages). Prefers registrar age
	// captured at domain creation (stored); falls back to live RDAP, then
	// Reloop added date.
	let age_check = check_domain_age_daily_cap(
		&state.db,
		&DomainAgeInput {
			id: &domain_record.id,
			domain: &domain_record.domain,
			created_at: domain_record.created_at,
			registered_at: domain_record.registered_at,
			daily_cap_override: domain_record.daily_cap_override.map(i64::from),
		},
		recipient_count,
		now_millis(),
	)
	.await
	.map_err(ApiError::internal)?;
	if !age_check.allowed
		&& let Some(cap) = age_check.cap
	{
		return Err(kumomta::domain_age_daily_cap_exceeded(
			&body.domain_name,
			age_check.age_days,
			cap,
			age_check.sent_today,
			recipient_count,
		));
	}

	let (decision, reservation) =
		reserve_send_credits(&state.db, &final_org_id, recipient_count, None)
			.await
			.map_err(ApiError::internal)?;
	if let ReserveDecision::Denied(denied) = decision {
		if denied.reason == DenyReason::Payment {
			return Err(kumomta::payment_overdue());
		}
		if denied.reason == DenyReason::Daily
			&& let Some(limit) = denied.daily_limit
		{
			return Err(kumomta::daily_quota_exceeded(
				denied.daily_used,
				limit,
				recipient_count,
			));
		}
		return Err(kumomta::quota_exceeded(
			denied.remaining,
			recipient_count,
			denied.monthly_credits,
		));
	}

	let email_log_id = new_email_log_id();
	let message_id = internal_message_id();
	let provider = match &domain_record.smtp_provider_id {
		Some(id) => format!("smtp:{id}"),
		None => "kumomta".to_string(),
	};
	let inserted = db::insert_email_log(
		&state.db,
		&NewEmailLog {
			id: &email_log_id,
			// Internal unique id, never the client Message-ID. The RFC header
			// is stored in rfc_message_id (non-unique) so the same Message-ID
			// across recipients/retries creates distinct rows.
			message_id: &message_id,
			rfc_message_id: Some(slice16(&body.message_id, 500)).filter(|id| !id.is_empty()),
			organization_id: &final_org_id,
			domain_id: &domain_record.id,
			user_id,
			apikey_id,
			from_email: &body.from_email,
			to_emails: &to_emails,
			subject: &subject,
			text_body: &text_body,
			html_body: &html_body,
			raw_message: body.raw_message.as_deref().filter(|r| !r.is_empty()),
			size: body.size as i64,
			provider: &provider,
			provider_message_id: body.provider_message_id.as_deref(),
		},
	)
	.await;
	let inserted = match inserted {
		Ok(inserted) => inserted,
		Err(error) => {
			refund(state, reservation.as_ref()).await?;
			return Err(ApiError::internal(error));
		}
	};
	let Some(inserted_id) = inserted else {
		refund(state, reservation.as_ref()).await?;
		return Err(kumomta::failed_to_insert_log());
	};

	state
		.bus
		.publish(
			events::EMAIL_SENT,
			&json!({
				"organizationId": final_org_id,
				"emailLogId": inserted_id,
				"recipientCount": to_emails.len(),
				"creditsReserved": true,
				"prepaidCharged": reservation.as_ref().map_or(0, |r| r.from_prepaid),
				"timestamp": iso(now_millis()),
			}),
		)
		.await
		.map_err(ApiError::internal)?;

	Ok(tracking_response(inserted_id, &domain_record, plain_text))
}

/// `if (reservation) await refundSendCredits({ reservation })`.
async fn refund(state: &AppState, reservation: Option<&CreditReservation>) -> ApiResult<()> {
	if let Some(reservation) = reservation {
		refund_send_credits(&state.db, reservation, None)
			.await
			.map_err(ApiError::internal)?;
	}
	Ok(())
}

/// `dns.code` for the log line.
fn dns_code(result: &SendingDomainDnsResult) -> &'static str {
	match result {
		SendingDomainDnsResult::Ok => "ok",
		SendingDomainDnsResult::NotFound => "not_found",
		SendingDomainDnsResult::Suspended => "suspended",
		SendingDomainDnsResult::Blocked { .. } => "blocked",
		SendingDomainDnsResult::SendingDisabled => "sending_disabled",
		SendingDomainDnsResult::Unverified { .. } => "unverified",
		SendingDomainDnsResult::LookupFailed { .. } => "lookup_failed",
	}
}

/// `rawMessage.length` (UTF-16 code units).
fn slice16_len(value: &str) -> usize {
	value.encode_utf16().count()
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDateTime;

	use super::*;

	#[test]
	fn bare_address_reads_like_typescript() {
		assert_eq!(bare_address(Some("<A@B.com>")).as_deref(), Some("a@b.com"));
		assert_eq!(
			bare_address(Some("Jane <Jane@X.io>")).as_deref(),
			Some("jane@x.io")
		);
		assert_eq!(bare_address(Some(" a@b.com ")).as_deref(), Some("a@b.com"));
		assert_eq!(bare_address(Some("nobody")), None);
		assert_eq!(bare_address(Some("")), None);
		assert_eq!(bare_address(None), None);
	}

	#[test]
	fn ids_and_limits() {
		let id = internal_message_id();
		let parts: Vec<&str> = id.split('_').collect();
		assert_eq!(parts[0], "msg");
		assert!(parts[1].parse::<i64>().is_ok());
		assert_eq!(parts[2].len(), 7);
		assert!(new_email_log_id().starts_with("eml_"));
		assert_eq!(wire_limit(1024 * 1024), 1_572_864.0);
		assert_eq!(wire_limit(5 * 1024 * 1024 + 1), 7_864_321.0);
	}

	fn domain(tracking: bool) -> LogDomain {
		LogDomain {
			id: "domain_1".into(),
			status: "active".into(),
			organization_id: "org_1".into(),
			is_click_tracking_enabled: tracking,
			is_open_tracking_enabled: false,
			is_tracking_domain: true,
			tracking_subdomain: "track".into(),
			domain: "acme.com".into(),
			system_verified: true,
			tls: None,
			smtp_provider_id: None,
			created_at: NaiveDateTime::default(),
			registered_at: None,
			daily_cap_override: None,
		}
	}

	#[test]
	fn tracking_domain_needs_a_verified_tracking_setup() {
		let response = tracking_response("eml_1".into(), &domain(true), None);
		assert_eq!(response.tracking_domain.as_deref(), Some("track.acme.com"));
		assert_eq!(response.tls, "opportunistic");
		assert_eq!(
			serde_json::to_value(&response).unwrap(),
			json!({
				"id": "eml_1",
				"trackingDomain": "track.acme.com",
				"clickTracking": true,
				"openTracking": false,
				"tls": "opportunistic",
			})
		);
		let response = tracking_response("eml_1".into(), &domain(false), Some("hi".into()));
		assert_eq!(response.tracking_domain, None);
		assert_eq!(serde_json::to_value(&response).unwrap()["plainText"], "hi");
		let mut unverified = domain(true);
		unverified.system_verified = false;
		assert_eq!(
			tracking_response("eml_1".into(), &unverified, None).tracking_domain,
			None
		);
	}

	#[test]
	fn header_from_keeps_the_display_name() {
		assert_eq!(
			smtp_header_from(Some("PayPal Support"), Some("a@x.com")).as_deref(),
			Some("PayPal Support <a@x.com>")
		);
		assert_eq!(
			smtp_header_from(Some("Evil <x@y.z>\r\nBcc"), Some("a@x.com")).as_deref(),
			Some("Evil  x@y.z   Bcc <a@x.com>")
		);
		assert_eq!(
			smtp_header_from(None, Some(" a@x.com ")).as_deref(),
			Some("a@x.com")
		);
		assert_eq!(smtp_header_from(Some("Name"), None), None);
	}

	#[test]
	fn content_guard_is_shadowed_unless_enforced() {
		assert_eq!(ContentGuardMode::parse(None), ContentGuardMode::Shadow);
		assert_eq!(ContentGuardMode::parse(Some("")), ContentGuardMode::Shadow);
		assert_eq!(
			ContentGuardMode::parse(Some("shadow")),
			ContentGuardMode::Shadow
		);
		assert_eq!(
			ContentGuardMode::parse(Some(" Enforce ")),
			ContentGuardMode::Enforce
		);
		let err = smtp_content_guard(
			Some("PayPal Support <help@excaliclaw.com>"),
			"<p>hi</p>",
			"",
		)
		.unwrap_err();
		assert_eq!(err.status, 403);
		assert!(
			smtp_content_guard(
				Some("Acme <a@acme.com>"),
				"<a href=\"https://acme.com\">a</a>",
				""
			)
			.is_ok()
		);
		assert!(smtp_content_guard(None, "", "https://bit.ly/x").is_err());
	}

	#[test]
	fn smtp_content_guard_rejects_like_the_api_with_403() {
		let from = smtp_header_from(Some("PayPal Support"), Some("help@excaliclaw.com")).unwrap();
		let err = assert_display_name_not_spoofed(&from)
			.map_err(as_policy_rejection)
			.unwrap_err();
		assert_eq!(err.status, 403);
		assert_eq!(err.body.message, "Sender display name not permitted");
		assert_eq!(
			err.body.why.as_deref(),
			Some("The display name \"PayPal Support\" resembles the protected brand \"paypal\"")
		);
		assert!(err.body.fix.is_some());
		let own = smtp_header_from(Some("Stripe"), Some("notify@stripe.com")).unwrap();
		assert!(assert_display_name_not_spoofed(&own).is_ok());

		let err = assert_urls_not_blocked(Some("<a href=\"https://bit.ly/x\">go</a>"), Some(""))
			.map_err(as_policy_rejection)
			.unwrap_err();
		assert_eq!(err.status, 403);
		assert_eq!(err.body.message, "Disallowed URL in email body");
		assert!(assert_urls_not_blocked(Some("<a href=\"https://acme.com\">a</a>"), None).is_ok());
	}

	#[test]
	fn inline_errors_read_like_typescript() {
		let e = no_envelope_recipients();
		assert_eq!(e.status, 400);
		let e = dns_lookup_failed("acme.com");
		assert_eq!(e.status, 503);
		assert_eq!(
			e.body.message,
			"Email was not sent. DNS for acme.com could not be checked just now, so the message was not accepted."
		);
	}
}
