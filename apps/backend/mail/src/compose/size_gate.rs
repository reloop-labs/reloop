//! `lib/size-gate.ts`: the size gate enforced from the org's billing plan.
//!
//! Single source of truth for "how big may this send be" is
//! `organization_plan.max_attachment_bytes`, which is materialized from the
//! pricing plan limits (free: 1 MB, paid: 5 MB) whenever the plan changes.
//! The mail service must never use a hardcoded byte cap here: that is what
//! let 10 MB attachments through only to die with a KumoMTA 413.
//!
//! Pricing semantics: `maxAttachmentBytes` applies BOTH per file and to the
//! total decoded attachments of one send. That bounds the base64-inflated
//! inject payload (~+33% + MIME overhead) under the KumoMTA HTTP limit.

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{
	ApiError,
	billing::{SELF_HOSTED_MAX_ATTACHMENT_BYTES, is_self_hosted},
};
use serde_json::Value;
use sqlx::PgPool;

use super::db;
use crate::{
	errors,
	errors::SendResult,
	js::{is_js_whitespace, js_trim},
	models::AttachmentInput,
};

/// Fallback when no plan row exists yet (matches the DB default + free plan).
pub const FALLBACK_FREE_ATTACHMENT_BYTES: i64 = 1024 * 1024;
/// Ceiling for the KumoMTA HTTP inject JSON payload. Must stay in sync with
/// `request_body_limit` in apps/backend/smtp/init.lua. Sized for the largest
/// paid plan: 5 MB decoded -> ~6.8 MB base64 + MIME/HTML overhead.
pub const KUMO_INJECT_PAYLOAD_LIMIT_BYTES: i64 = 15 * 1024 * 1024;

/// `{ maxAttachmentBytes, planId }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentLimit {
	pub max_attachment_bytes: i64,
	pub plan_id: String,
}

/// `getOrgAttachmentLimit`.
pub async fn get_org_attachment_limit(
	db: &PgPool,
	organization_id: &str,
) -> SendResult<AttachmentLimit> {
	if is_self_hosted() {
		return Ok(AttachmentLimit {
			max_attachment_bytes: SELF_HOSTED_MAX_ATTACHMENT_BYTES,
			plan_id: "self-hosted".into(),
		});
	}
	Ok(match db::org_attachment_limit(db, organization_id).await? {
		None => AttachmentLimit {
			max_attachment_bytes: FALLBACK_FREE_ATTACHMENT_BYTES,
			plan_id: "free".into(),
		},
		Some((max_attachment_bytes, plan_id)) => AttachmentLimit {
			max_attachment_bytes: i64::from(max_attachment_bytes),
			plan_id,
		},
	})
}

/// `/^[A-Za-z0-9+/=\s\r\n]+$/` (JS `\s`).
static BASE64ISH: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"^(?:[A-Za-z0-9+/=\r\n]|{})+$",
		reloop_send::template_vars::JS_SPACE
	))
	.unwrap()
});

/// `estimateAttachmentBytes`: decoded byte estimate for a not-yet
/// materialized request attachment. `None` for path attachments (and any
/// non-string content): those are sized once fetched.
pub fn estimate_attachment_bytes(content: Option<&Value>) -> Option<i64> {
	let Some(Value::String(content)) = content else {
		return None;
	};
	let raw = js_trim(content);
	if raw.is_empty() {
		return Some(0);
	}
	// data: URLs carry a mediatype prefix: strip it before measuring.
	let base64_part = if raw.contains(',') && raw.starts_with("data:") {
		raw.rsplit(',').next().unwrap_or("")
	} else {
		raw
	};
	// Heuristic: base64 payloads are long + base64 alphabet. Plain text
	// falls back to UTF-8 length so small text attachments aren't inflated.
	let looks_base64 = base64_part.encode_utf16().count() >= 64 && BASE64ISH.is_match(base64_part);
	if looks_base64 {
		let clean: String = base64_part
			.chars()
			.filter(|c| !is_js_whitespace(*c))
			.collect();
		let padding = if clean.ends_with("==") {
			2
		} else if clean.ends_with('=') {
			1
		} else {
			0
		};
		return Some((clean.len() as i64 * 3) / 4 - padding);
	}
	Some(raw.len() as i64)
}

/// `assertAttachmentsWithinPlan`: fail fast BEFORE credits are reserved,
/// logs created, or KumoMTA is hit. 413 on the first violation; returns
/// `totalEstimated`.
pub fn assert_attachments_within_plan(
	attachments: Option<&[AttachmentInput]>,
	max_attachment_bytes: i64,
	plan_id: &str,
) -> Result<i64, ApiError> {
	let Some(attachments) = attachments.filter(|a| !a.is_empty()) else {
		return Ok(0);
	};
	let mut total = 0;
	for att in attachments {
		// Path attachments have no size until fetched. materializeAttachments
		// enforces the per-file AND combined limit for them, capping each
		// fetch at the budget left after the inline content counted here.
		let Some(estimated) = estimate_attachment_bytes(att.content.as_ref()) else {
			continue;
		};
		total += estimated;
		if estimated > max_attachment_bytes {
			return Err(errors::attachment_too_large(
				att.filename.as_deref().unwrap_or("(unnamed)"),
				estimated,
				max_attachment_bytes,
				plan_id,
			));
		}
	}
	if total > max_attachment_bytes {
		return Err(errors::attachment_too_large(
			"all attachments combined",
			total,
			max_attachment_bytes,
			plan_id,
		));
	}
	Ok(total)
}

/// `assertInjectPayloadWithinLimit`: guards the final base64-inflated
/// inject payload before POSTing to Kumo.
pub fn assert_inject_payload_within_limit(payload_bytes: i64) -> Result<(), ApiError> {
	if payload_bytes > KUMO_INJECT_PAYLOAD_LIMIT_BYTES {
		return Err(errors::payload_too_large(
			payload_bytes,
			KUMO_INJECT_PAYLOAD_LIMIT_BYTES,
		));
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use base64::{Engine, engine::general_purpose::STANDARD};
	use serde_json::json;

	use super::*;

	const MB: i64 = 1024 * 1024;

	fn b64(len: usize) -> Value {
		Value::String(STANDARD.encode(vec![0u8; len]))
	}

	fn att(filename: &str, content: Value) -> AttachmentInput {
		AttachmentInput {
			filename: Some(filename.into()),
			content: Some(content),
			..Default::default()
		}
	}

	// ── test/size-gate.test.ts: estimateAttachmentBytes ──

	#[test]
	fn estimates_base64_content_at_decoded_size() {
		assert_eq!(estimate_attachment_bytes(Some(&b64(3000))), Some(3000));
	}

	#[test]
	fn measures_plain_text_as_utf8() {
		assert_eq!(estimate_attachment_bytes(Some(&json!("hello"))), Some(5));
		assert_eq!(estimate_attachment_bytes(Some(&json!(" é "))), Some(2));
	}

	#[test]
	fn returns_none_for_path_attachments() {
		assert_eq!(estimate_attachment_bytes(None), None);
		assert_eq!(
			estimate_attachment_bytes(Some(&json!({"path": "/x"}))),
			None
		);
	}

	#[test]
	fn data_urls_are_measured_without_their_prefix() {
		let raw = format!("data:application/pdf;base64,{}", b64(300).as_str().unwrap());
		assert_eq!(estimate_attachment_bytes(Some(&json!(raw))), Some(300));
	}

	// ── test/size-gate.test.ts: assertAttachmentsWithinPlan ──

	#[test]
	fn passes_small_attachments() {
		let total =
			assert_attachments_within_plan(Some(&[att("a.txt", json!("hi"))]), MB, "free").unwrap();
		assert_eq!(total, 2);
	}

	#[test]
	fn rejects_a_single_file_over_the_plan_limit_with_413() {
		let err = assert_attachments_within_plan(
			Some(&[att("big.pdf", b64(2 * MB as usize))]),
			MB,
			"free",
		)
		.unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
		assert_eq!(
			err.body.why.as_deref(),
			Some(
				"Attachment 'big.pdf' is 2.00 MB, but your 'free' plan allows 1.00 MB (per file and total per email)"
			)
		);
	}

	#[test]
	fn rejects_combined_total_over_the_plan_limit() {
		let each = b64(600 * 1024);
		let err = assert_attachments_within_plan(
			Some(&[att("a.pdf", each.clone()), att("b.pdf", each)]),
			MB,
			"free",
		)
		.unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
		assert!(
			err.body
				.why
				.as_deref()
				.unwrap()
				.starts_with("Attachment 'all attachments combined'")
		);
	}

	#[test]
	fn allows_paid_limit_files() {
		let total = assert_attachments_within_plan(
			Some(&[att("deck.pdf", b64(4 * MB as usize))]),
			5 * MB,
			"individual",
		)
		.unwrap();
		assert_eq!(total, 4 * MB);
	}

	#[test]
	fn nothing_attached_is_zero() {
		assert_eq!(assert_attachments_within_plan(None, MB, "free").unwrap(), 0);
		assert_eq!(
			assert_attachments_within_plan(Some(&[]), MB, "free").unwrap(),
			0
		);
	}

	// ── test/size-gate.test.ts: assertInjectPayloadWithinLimit ──

	#[test]
	fn rejects_wire_payloads_over_the_kumo_ceiling() {
		let err =
			assert_inject_payload_within_limit(KUMO_INJECT_PAYLOAD_LIMIT_BYTES + 1).unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
	}

	#[test]
	fn passes_payloads_under_the_ceiling() {
		assert!(assert_inject_payload_within_limit(KUMO_INJECT_PAYLOAD_LIMIT_BYTES - 1).is_ok());
	}
}
