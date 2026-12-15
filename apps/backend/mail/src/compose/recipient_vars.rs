//! `lib/recipient-vars.ts`: reserved template variables Reloop fills per
//! recipient, so templates work the same whether they go out through the
//! API, an automation or a campaign:
//!
//! `{{{FIRST_NAME}}} {{{LAST_NAME}}} {{{EMAIL}}} {{{UNSUBSCRIBE_URL}}}`
//!
//! `unsubscribe_url` (what the template editor's Footer and unsubscribe link
//! insert) is an alias of UNSUBSCRIBE_URL.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;
use reloop_send::template_vars::{JS_SPACE, JsObject};
use reloop_service::unsubscribe;

use super::db;
use crate::{
	config::DEFAULT_PREFERENCES_SECRET, errors::SendResult, models::HeaderMap, state::AppState,
};

static RESERVED_VAR_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"\{{\{{\{{{JS_SPACE}*(?:FIRST_NAME|LAST_NAME|EMAIL|UNSUBSCRIBE_URL|unsubscribe_url){JS_SPACE}*\}}\}}\}}"
	))
	.unwrap()
});
static UNSUBSCRIBE_VAR_RE: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"\{{\{{\{{{JS_SPACE}*(?:UNSUBSCRIBE_URL|unsubscribe_url){JS_SPACE}*\}}\}}\}}"
	))
	.unwrap()
});

/// `RecipientVars`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipientVars {
	/// Values for the reserved placeholders. Empty when unknown.
	pub vars: JsObject,
	/// List-Unsubscribe headers to add when the email has an unsubscribe link.
	pub headers: HeaderMap,
}

/// `usesRecipientVars`: true when any of `parts` uses a reserved
/// per-recipient placeholder.
pub fn uses_recipient_vars(parts: &[Option<&str>]) -> bool {
	parts
		.iter()
		.any(|part| part.is_some_and(|p| !p.is_empty() && RESERVED_VAR_RE.is_match(p)))
}

/// `canSignTokens`: the contacts service refuses to start in production
/// with the default secret, so a token signed with it would never verify.
fn can_sign_tokens(state: &AppState) -> bool {
	!state.config.is_production() || state.config.preferences_secret != DEFAULT_PREFERENCES_SECRET
}

/// `firstAddress`.
fn first_address(value: Option<&crate::models::OneOrMany>) -> Option<&str> {
	match value? {
		crate::models::OneOrMany::One(value) if value.is_empty() => None,
		crate::models::OneOrMany::One(value) => Some(value),
		crate::models::OneOrMany::Many(values) => values.first().map(String::as_str),
	}
}

/// `resolveRecipientVars`: the reserved variables for one send. Personal
/// values (names and a signed one-click unsubscribe link) need exactly one
/// recipient who is a contact of the organization; anyone else gets a
/// mailto unsubscribe link to the sender, so the link is never empty or a
/// raw placeholder.
pub async fn resolve_recipient_vars(
	state: &AppState,
	organization_id: &str,
	recipient: &super::template::Recipient<'_>,
	parts: &[Option<&str>],
) -> SendResult<RecipientVars> {
	let recipients = recipient.to.as_slice();
	let single = if recipients.len() == 1 {
		unsubscribe::extract_sender_mailbox(recipients.first().map_or("", String::as_str))
	} else {
		None
	};
	let reply_to = first_address(recipient.reply_to);

	let mut vars = JsObject::new();
	vars.set("FIRST_NAME", String::new());
	vars.set("LAST_NAME", String::new());
	vars.set("EMAIL", single.clone().unwrap_or_default());

	let mut contact = None;
	if let Some(single) = &single {
		contact = db::find_contact(&state.db, organization_id, single).await?;
		let (first, last) = contact
			.as_ref()
			.map(|(_, first, last)| (first.clone(), last.clone()))
			.unwrap_or_default();
		vars.set("FIRST_NAME", first.unwrap_or_default());
		vars.set("LAST_NAME", last.unwrap_or_default());
	}

	let mut headers = HeaderMap::default();
	let uses_unsubscribe = parts
		.iter()
		.any(|part| part.is_some_and(|p| !p.is_empty() && UNSUBSCRIBE_VAR_RE.is_match(p)));
	if !uses_unsubscribe {
		return Ok(RecipientVars { vars, headers });
	}

	let mut unsubscribe_url = None;
	let mut one_click_url = None;
	match &contact {
		Some((contact_id, _, _)) if can_sign_tokens(state) => {
			let token = unsubscribe::sign_preferences_token(
				contact_id,
				organization_id,
				&state.config.preferences_secret,
			);
			let base = unsubscribe::resolve_unsubscribe_base(
				&state.db,
				organization_id,
				recipient.from,
				&state.config.tracking_base_url,
				state.config.tracking_protocol(),
			)
			.await?;
			unsubscribe_url = Some(unsubscribe::unsubscribe_page_url(&token, &base));
			one_click_url = Some(unsubscribe::one_click_unsubscribe_url(&token, &base));
		}
		Some(_) => {
			tracing::warn!(
				organization_id,
				"PREFERENCES_SECRET is not set for the mail service; unsubscribe links fall back to mailto"
			);
		}
		None => {}
	}

	let unsubscribe_url = unsubscribe_url
		.or_else(|| unsubscribe::mailto_unsubscribe_url(recipient.from, reply_to))
		.unwrap_or_default();
	vars.set("UNSUBSCRIBE_URL", unsubscribe_url.clone());
	vars.set("unsubscribe_url", unsubscribe_url);
	for (name, value) in
		unsubscribe::list_unsubscribe_headers(one_click_url.as_deref(), recipient.from, reply_to)
	{
		headers.set(name, value);
	}
	Ok(RecipientVars { vars, headers })
}

/// `mergeMissingHeaders`: add `extra` headers the caller did not set
/// themselves (case-insensitive). The caller's own List-Unsubscribe wins;
/// the pair is never mixed.
pub fn merge_missing_headers(headers: Option<HeaderMap>, extra: &HeaderMap) -> Option<HeaderMap> {
	let names: HashSet<String> = headers
		.iter()
		.flat_map(|h| h.iter().map(|(name, _)| name.to_lowercase()))
		.collect();
	let missing: Vec<(&str, &str)> = extra
		.iter()
		.filter(|(name, _)| !names.contains(&name.to_lowercase()))
		.collect();
	if names.contains("list-unsubscribe") || missing.is_empty() {
		return headers;
	}
	let mut merged = headers.unwrap_or_default();
	for (name, value) in missing {
		merged.set(name, value.to_string());
	}
	Some(merged)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn map(pairs: &[(&str, &str)]) -> HeaderMap {
		HeaderMap(
			pairs
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
		)
	}

	// ── test/recipient-vars.test.ts: usesRecipientVars ──

	#[test]
	fn detects_the_editors_lowercase_unsubscribe_placeholder() {
		assert!(uses_recipient_vars(&[Some(
			r#"<a href="{{{unsubscribe_url}}}">Unsubscribe</a>"#
		)]));
	}

	#[test]
	fn detects_reserved_contact_fields_with_inner_whitespace() {
		assert!(uses_recipient_vars(&[None, Some("Hi {{{ FIRST_NAME }}}")]));
	}

	#[test]
	fn ignores_custom_variables_and_double_braces() {
		assert!(!uses_recipient_vars(&[
			Some("{{{company}}} {{FIRST_NAME}}"),
			None
		]));
	}

	// ── test/recipient-vars.test.ts: mergeMissingHeaders ──

	fn unsubscribe_pair() -> HeaderMap {
		map(&[
			("List-Unsubscribe", "<https://x/one-click/t>"),
			("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
		])
	}

	#[test]
	fn adds_list_unsubscribe_when_the_caller_set_none() {
		assert_eq!(
			merge_missing_headers(Some(map(&[("X-Tag", "a")])), &unsubscribe_pair()),
			Some(map(&[
				("X-Tag", "a"),
				("List-Unsubscribe", "<https://x/one-click/t>"),
				("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
			]))
		);
	}

	#[test]
	fn keeps_the_callers_own_list_unsubscribe_pair_untouched() {
		let own = map(&[("list-unsubscribe", "<mailto:me@acme.com>")]);
		assert_eq!(
			merge_missing_headers(Some(own.clone()), &unsubscribe_pair()),
			Some(own)
		);
	}

	#[test]
	fn leaves_headers_alone_when_there_is_nothing_to_add() {
		assert_eq!(merge_missing_headers(None, &HeaderMap::default()), None);
	}

	// ── test/recipient-vars.test.ts: unsubscribe fallbacks (shared crate) ──

	#[test]
	fn mailto_link_prefers_reply_to_over_from() {
		assert_eq!(
			unsubscribe::mailto_unsubscribe_url("Acme <news@acme.com>", Some("help@acme.com"))
				.as_deref(),
			Some("mailto:help@acme.com?subject=unsubscribe")
		);
	}

	#[test]
	fn headers_without_a_contact_carry_only_the_mailto_link() {
		assert_eq!(
			unsubscribe::list_unsubscribe_headers(None, "news@acme.com", None),
			vec![(
				"List-Unsubscribe",
				"<mailto:news@acme.com?subject=unsubscribe>".to_string()
			)]
		);
	}

	#[test]
	fn one_click_headers_when_a_signed_link_exists() {
		let headers = unsubscribe::list_unsubscribe_headers(
			Some("https://link.acme.com/api/contacts/v1/preferences/one-click/t"),
			"news@acme.com",
			None,
		);
		assert_eq!(
			headers[1],
			(
				"List-Unsubscribe-Post",
				"List-Unsubscribe=One-Click".to_string()
			)
		);
		assert!(
			headers[0]
				.1
				.starts_with("<https://link.acme.com/api/contacts/v1/preferences/one-click/t>")
		);
	}
}
