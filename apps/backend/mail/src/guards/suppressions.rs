//! Step 2b (`checkSuppressions_step2b`): global suppression list
//! enforcement on transactional API sends.
//!
//! Suppression is checked PLATFORM-WIDE, not just within the sending org:
//! delivering to an address that hard-bounced or complained in any org
//! still harms the shared sending IP reputation.
//!
//!  - Normalises all recipient addresses (To + CC + BCC) to bare emails.
//!  - Looks up each one across ALL orgs in the contact table (`lower(email)`).
//!  - Contacts with status = "blocked" OR a non-null suppression reason
//!    (hard_bounce | spam_complaint | mailbox_full) are filtered out.
//!  - Org override: if the sending org removed its own suppression for an
//!    address (`contact.unsuppressed_at`), other orgs' suppressions
//!    recorded before that removal are ignored for this org.
//!  - Another org's suppression that blocks this send is mirrored into the
//!    sending org so it shows in (and can be removed from) its list.
//!  - If EVERY recipient is suppressed → 400; if every To is → 400; else the
//!    suppressed ones are dropped and the send continues.

use std::collections::{HashMap, HashSet};

use chrono::NaiveDateTime;
use sqlx::PgPool;

use super::{bare_email, db, js_to_array};
use crate::{
	errors::SendResult,
	models::{OneOrMany, SendEmailBody},
};

/// One removed recipient (`{ email, reason }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suppressed {
	pub email: String,
	pub reason: String,
}

/// What the rows decide (`overrideByEmail` / dedup loop of the TS step).
#[derive(Debug, Default, PartialEq, Eq)]
struct Decision {
	/// `suppressedByEmail`: email → most severe reason, in first-seen order.
	suppressed: Vec<(String, String)>,
	/// `foreignSuppression` minus the org's own suppressed addresses, in
	/// first-seen order: email → (reason, suppressedAt).
	foreign: Vec<(String, String, NaiveDateTime)>,
}

fn decide(rows: &[db::SuppressionRow], organization_id: &str) -> Decision {
	// When the sending org removed its own suppression for an address, other
	// orgs' suppressions recorded before that removal no longer apply to it.
	let mut override_by_email: HashMap<String, NaiveDateTime> = HashMap::new();
	for row in rows {
		if row.organization_id == organization_id
			&& let Some(unsuppressed_at) = row.unsuppressed_at
			&& row.status != "blocked"
			&& row.suppression_reason.as_deref().is_none_or(str::is_empty)
		{
			override_by_email.insert(row.email.to_lowercase(), unsuppressed_at);
		}
	}

	// Deduplicate: keep the most severe reason per email.
	let mut suppressed_by_email: Vec<(String, String)> = Vec::new();
	let mut own_suppressed: HashSet<String> = HashSet::new();
	let mut foreign: Vec<(String, String, NaiveDateTime)> = Vec::new();
	for row in rows {
		let reason_set = row.suppression_reason.as_deref().filter(|r| !r.is_empty());
		if row.status != "blocked" && reason_set.is_none() {
			continue;
		}
		// Only system suppressions (bounce, full mailbox, spam complaint)
		// apply across orgs. A blocked row without a reason was suppressed by
		// a person in that org and must not stop other orgs from sending.
		if row.organization_id != organization_id && reason_set.is_none() {
			continue;
		}
		let key = row.email.to_lowercase();
		let suppressed_at = row.suppressed_at.unwrap_or(row.updated_at);
		if row.organization_id != organization_id
			&& override_by_email
				.get(&key)
				.is_some_and(|at| suppressed_at <= *at)
		{
			continue;
		}
		if row.organization_id == organization_id {
			own_suppressed.insert(key.clone());
		} else if let Some(reason) = reason_set
			&& !foreign.iter().any(|(email, ..)| *email == key)
		{
			foreign.push((key.clone(), reason.to_string(), suppressed_at));
		}
		// `suppressionReason ?? status ?? "blocked"`.
		let reason = row
			.suppression_reason
			.clone()
			.unwrap_or_else(|| row.status.clone());
		// hard_bounce and spam_complaint take priority over "blocked".
		match suppressed_by_email
			.iter_mut()
			.find(|(email, _)| *email == key)
		{
			None => suppressed_by_email.push((key, reason)),
			Some(entry) if reason != "blocked" => entry.1 = reason,
			Some(_) => {}
		}
	}

	foreign.retain(|(email, ..)| !own_suppressed.contains(email));
	Decision {
		suppressed: suppressed_by_email,
		foreign,
	}
}

/// `resolveContactOwner`: the sender, or the API key's owner. Internal
/// cron/flush sends use a synthetic "system" principal.
async fn resolve_contact_owner(
	db: &PgPool,
	user_id: Option<&str>,
	api_key_id: Option<&str>,
) -> sqlx::Result<Option<String>> {
	if let Some(user_id) = user_id.filter(|u| !u.is_empty() && *u != "system") {
		return Ok(Some(user_id.to_string()));
	}
	let Some(api_key_id) = api_key_id.filter(|k| !k.is_empty()) else {
		return Ok(None);
	};
	db::api_key_user_id(db, api_key_id).await
}

/// `mirrorForeignSuppressions`: another org's suppression blocked this
/// send, but the sending org has no suppressed row for the address, so it
/// would have nothing to see or remove. Copy the suppression into the
/// sending org (keeping the original `suppressedAt`). Best effort: a failure
/// never changes the send outcome.
async fn mirror_foreign_suppressions(
	db: &PgPool,
	organization_id: &str,
	user_id: Option<&str>,
	api_key_id: Option<&str>,
	suppressions: &[(String, String, NaiveDateTime)],
) {
	let result: sqlx::Result<()> = async {
		let Some(owner_user_id) = resolve_contact_owner(db, user_id, api_key_id).await? else {
			return Ok(());
		};
		for (email, reason, suppressed_at) in suppressions {
			db::mirror_suppression(
				db,
				email,
				organization_id,
				&owner_user_id,
				reason,
				*suppressed_at,
			)
			.await?;
		}
		Ok(())
	}
	.await;
	if let Err(error) = result {
		tracing::warn!(
			organization_id,
			error = %error,
			"Failed to mirror another org's suppression into sending org"
		);
	}
}

/// `filterList`: drop suppressed recipients, keeping their original
/// RFC 5322 form.
fn filter_list(list: &[String], suppressed: &[(String, String)]) -> Vec<String> {
	list.iter()
		.filter(|r| {
			let bare = bare_email(r);
			!suppressed.iter().any(|(email, _)| *email == bare)
		})
		.cloned()
		.collect()
}

/// The 400s and the rewritten body, once the suppressed set is known.
fn apply(
	mut body: SendEmailBody,
	suppressed_by_email: Vec<(String, String)>,
) -> SendResult<(SendEmailBody, Vec<Suppressed>)> {
	let to_list = js_to_array(Some(&body.to)).to_vec();
	let cc_list = js_to_array(body.cc.as_ref()).to_vec();
	let bcc_list = js_to_array(body.bcc.as_ref()).to_vec();

	let clean_to = filter_list(&to_list, &suppressed_by_email);
	let clean_cc = filter_list(&cc_list, &suppressed_by_email);
	let clean_bcc = filter_list(&bcc_list, &suppressed_by_email);

	let suppressed: Vec<Suppressed> = suppressed_by_email
		.into_iter()
		.map(|(email, reason)| Suppressed { email, reason })
		.collect();

	let remaining = clean_to.len() + clean_cc.len() + clean_bcc.len();
	tracing::warn!(
		suppressed = suppressed.len(),
		remaining,
		"Suppressed recipients removed from transactional send"
	);
	tracing::debug!(
		suppressed = ?suppressed.iter().map(|s| format!("{} ({})", s.email, s.reason)).collect::<Vec<_>>(),
		"Suppressed recipients"
	);

	let suppressed_summary = suppressed
		.iter()
		.map(|s| format!("{} ({})", s.email, s.reason))
		.collect::<Vec<_>>()
		.join(", ");

	// If every recipient was suppressed, fail rather than sending nothing silently.
	if clean_to.is_empty() && clean_cc.is_empty() && clean_bcc.is_empty() {
		return Err(reloop_service::ApiError::new(
			400,
			format!("All recipients are on the suppression list: {suppressed_summary}"),
		)
		.why("Every recipient address is on the suppression list because an earlier email hard-bounced, filled a full mailbox, or was reported as spam")
		.fix("Remove the address from the Suppression tab on the Contacts page if it should receive email again, or send to a different address")
		.into());
	}

	// At least one To address is required for a valid send.
	if clean_to.is_empty() {
		return Err(reloop_service::ApiError::new(
			400,
			format!("No valid recipients in To field. Suppressed: {suppressed_summary}"),
		)
		.why("All addresses in the To field are on the suppression list. A valid To address is required even if CC/BCC recipients remain.")
		.fix("Provide at least one non-suppressed address in the To field, or remove the address from the Suppression tab on the Contacts page")
		.into());
	}

	body.to = OneOrMany::from_list(clean_to);
	if !cc_list.is_empty() {
		body.cc = Some(OneOrMany::from_list(clean_cc));
	}
	if !bcc_list.is_empty() {
		body.bcc = Some(OneOrMany::from_list(clean_bcc));
	}
	Ok((body, suppressed))
}

/// `checkSuppressions_step2b`: the body with suppressed recipients removed
/// (a single remaining address stays a string), and who was removed.
pub async fn check_suppressions_step2b(
	db: &PgPool,
	organization_id: &str,
	body: SendEmailBody,
	user_id: Option<&str>,
	api_key_id: Option<&str>,
) -> SendResult<(SendEmailBody, Vec<Suppressed>)> {
	// Collect all recipient addresses across To / CC / BCC.
	let all_bare: Vec<String> = js_to_array(Some(&body.to))
		.iter()
		.chain(js_to_array(body.cc.as_ref()))
		.chain(js_to_array(body.bcc.as_ref()))
		.map(|r| bare_email(r))
		.filter(|r| !r.is_empty())
		.collect();

	if all_bare.is_empty() {
		return Ok((body, Vec::new()));
	}

	// Platform-global lookup, plus the sending org's own override rows.
	let rows = db::suppression_rows(db, &all_bare, organization_id).await?;
	let decision = decide(&rows, organization_id);

	if !decision.foreign.is_empty() {
		mirror_foreign_suppressions(db, organization_id, user_id, api_key_id, &decision.foreign)
			.await;
	}

	if decision.suppressed.is_empty() {
		return Ok((body, Vec::new()));
	}
	apply(body, decision.suppressed)
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;

	fn at(day: u32) -> NaiveDateTime {
		NaiveDate::from_ymd_opt(2026, 1, day)
			.unwrap()
			.and_hms_opt(0, 0, 0)
			.unwrap()
	}

	fn row(
		email: &str,
		org: &str,
		status: &str,
		reason: Option<&str>,
		suppressed_at: Option<u32>,
		unsuppressed_at: Option<u32>,
	) -> db::SuppressionRow {
		db::SuppressionRow {
			email: email.into(),
			organization_id: org.into(),
			status: status.into(),
			suppression_reason: reason.map(Into::into),
			suppressed_at: suppressed_at.map(at),
			updated_at: at(1),
			unsuppressed_at: unsuppressed_at.map(at),
		}
	}

	fn body(to: OneOrMany, cc: Option<OneOrMany>) -> SendEmailBody {
		serde_json::from_value(serde_json::json!({
			"from": "me@mine.com",
			"to": to,
			"cc": cc,
			"subject": "Hi",
		}))
		.unwrap()
	}

	// ── suppression-case.test.ts ──

	#[test]
	fn lookup_compares_lower_email() {
		assert_eq!(db::CONTACT_EMAIL_MATCHES, "lower(email) = ANY($1)");
	}

	#[test]
	fn mixed_case_rows_match_by_lowercased_key() {
		let rows = [row(
			"Bounced@X.com",
			"org_b",
			"subscribed",
			Some("hard_bounce"),
			Some(2),
			None,
		)];
		let decision = decide(&rows, "org_a");
		assert_eq!(
			decision.suppressed,
			vec![("bounced@x.com".to_string(), "hard_bounce".to_string())]
		);
		assert_eq!(
			decision.foreign,
			vec![(
				"bounced@x.com".to_string(),
				"hard_bounce".to_string(),
				at(2)
			)]
		);
	}

	#[test]
	fn manual_blocks_only_apply_in_their_own_org() {
		let rows = [
			row("a@x.com", "org_b", "blocked", None, Some(2), None),
			row("b@x.com", "org_a", "blocked", None, Some(2), None),
		];
		let decision = decide(&rows, "org_a");
		assert_eq!(
			decision.suppressed,
			vec![("b@x.com".to_string(), "blocked".to_string())]
		);
		assert!(decision.foreign.is_empty());
	}

	#[test]
	fn the_org_override_ignores_older_foreign_suppressions_only() {
		let rows = [
			row("a@x.com", "org_a", "subscribed", None, None, Some(10)),
			row(
				"a@x.com",
				"org_b",
				"subscribed",
				Some("hard_bounce"),
				Some(5),
				None,
			),
			row(
				"a@x.com",
				"org_c",
				"subscribed",
				Some("spam_complaint"),
				Some(11),
				None,
			),
		];
		let decision = decide(&rows, "org_a");
		assert_eq!(
			decision.suppressed,
			vec![("a@x.com".to_string(), "spam_complaint".to_string())]
		);
		assert_eq!(
			decision.foreign,
			vec![("a@x.com".to_string(), "spam_complaint".to_string(), at(11))]
		);
		// The override timestamp itself still counts as "before".
		let rows = [
			row("a@x.com", "org_a", "subscribed", None, None, Some(10)),
			row(
				"a@x.com",
				"org_b",
				"subscribed",
				Some("hard_bounce"),
				Some(10),
				None,
			),
		];
		assert_eq!(decide(&rows, "org_a"), Decision::default());
	}

	#[test]
	fn a_reason_beats_blocked_and_own_rows_are_not_mirrored() {
		let rows = [
			row("a@x.com", "org_a", "blocked", None, Some(2), None),
			row(
				"a@x.com",
				"org_b",
				"subscribed",
				Some("mailbox_full"),
				Some(3),
				None,
			),
		];
		let decision = decide(&rows, "org_a");
		assert_eq!(
			decision.suppressed,
			vec![("a@x.com".to_string(), "mailbox_full".to_string())]
		);
		assert!(decision.foreign.is_empty());
	}

	#[test]
	fn suppressed_at_falls_back_to_updated_at() {
		let rows = [row(
			"a@x.com",
			"org_b",
			"blocked",
			Some("hard_bounce"),
			None,
			None,
		)];
		assert_eq!(decide(&rows, "org_a").foreign[0].2, at(1));
	}

	#[test]
	fn removes_suppressed_recipients_keeping_their_form() {
		let b = body(
			OneOrMany::Many(vec!["Bob <BOB@x.com>".into(), "ann@x.com".into()]),
			Some(OneOrMany::One("cc@x.com".into())),
		);
		let (out, suppressed) = apply(
			b,
			vec![
				("bob@x.com".into(), "hard_bounce".into()),
				("cc@x.com".into(), "blocked".into()),
			],
		)
		.unwrap();
		assert_eq!(out.to, OneOrMany::One("ann@x.com".into()));
		assert_eq!(out.cc, Some(OneOrMany::Many(vec![])));
		assert_eq!(out.bcc, None);
		assert_eq!(suppressed.len(), 2);
		assert_eq!(
			suppressed[0],
			Suppressed {
				email: "bob@x.com".into(),
				reason: "hard_bounce".into()
			}
		);
	}

	#[test]
	fn every_recipient_suppressed_is_a_400() {
		let b = body(OneOrMany::One("bob@x.com".into()), None);
		let err = apply(b, vec![("bob@x.com".into(), "hard_bounce".into())])
			.unwrap_err()
			.into_api_error();
		assert_eq!(err.status.as_u16(), 400);
		assert_eq!(
			err.body.message,
			"All recipients are on the suppression list: bob@x.com (hard_bounce)"
		);
	}

	#[test]
	fn every_to_suppressed_is_a_400() {
		let b = body(
			OneOrMany::One("bob@x.com".into()),
			Some(OneOrMany::One("cc@x.com".into())),
		);
		let err = apply(b, vec![("bob@x.com".into(), "spam_complaint".into())])
			.unwrap_err()
			.into_api_error();
		assert_eq!(err.status.as_u16(), 400);
		assert_eq!(
			err.body.message,
			"No valid recipients in To field. Suppressed: bob@x.com (spam_complaint)"
		);
	}
}
