//! Which mailboxes may the calling API key touch? (`lib/api-key-mailbox-scope.ts`)
//!
//! API keys can be restricted to domains or exact addresses (`api_key_scope`).
//! The mail service, SMTP AUTH and IMAP login enforce that; the inbox API
//! has to as well, or a restricted key could read and send from every mailbox
//! in the organization. Session (dashboard) requests and unrestricted keys get
//! full access, so every helper here is a no-op for them.
//!
//! Routes resolve the scope once ([`resolve_mailbox_scope`]), check it with
//! the `assert_*` helpers, then call the mail store with
//! [`MailboxScope::Unrestricted`], as the TS controllers passed
//! `UNRESTRICTED_MAILBOX_SCOPE`.

use std::sync::LazyLock;

use regex::Regex;
use reloop_mailstore::ids::{parse_message_id, parse_thread_id};
use reloop_service::{
	ApiError, ApiResult,
	scope::{SenderScope, js_trim, normalize_address},
};
use sqlx::PgPool;

use crate::errors;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxScope {
	/// Sessions and keys without scope rows (`{ restricted: false }`).
	Unrestricted,
	Restricted {
		/// Mailboxes in the organization whose address the key allows.
		mailbox_ids: Vec<String>,
		/// The key's raw scope, for addresses that have no mailbox row.
		key_scope: SenderScope,
	},
}

/// `UNRESTRICTED_MAILBOX_SCOPE`.
pub const UNRESTRICTED: MailboxScope = MailboxScope::Unrestricted;

impl MailboxScope {
	pub fn is_restricted(&self) -> bool {
		matches!(self, Self::Restricted { .. })
	}
}

/// A mailbox's id and address.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MailboxAddress {
	pub id: String,
	pub email: String,
}

/// `buildMailboxScope`: narrow the organization's mailboxes to the ones the
/// key allows.
pub fn build_mailbox_scope(key_scope: SenderScope, mailboxes: &[MailboxAddress]) -> MailboxScope {
	if !key_scope.is_restricted() {
		return MailboxScope::Unrestricted;
	}
	let mailbox_ids = mailboxes
		.iter()
		.filter(|m| key_scope.allows_address(&m.email))
		.map(|m| m.id.clone())
		.collect();
	MailboxScope::Restricted {
		mailbox_ids,
		key_scope,
	}
}

/// `resolveMailboxScope`: the scope for this request. No API key means a
/// session: full access.
pub async fn resolve_mailbox_scope(
	db: &PgPool,
	organization_id: &str,
	api_key_id: Option<&str>,
) -> ApiResult<MailboxScope> {
	let Some(api_key_id) = api_key_id.filter(|id| !id.is_empty()) else {
		return Ok(MailboxScope::Unrestricted);
	};
	let key_scope = reloop_service::scope::load(db, api_key_id)
		.await
		.map_err(ApiError::internal)?;
	if !key_scope.is_restricted() {
		return Ok(MailboxScope::Unrestricted);
	}
	let mailboxes: Vec<MailboxAddress> =
		sqlx::query_as("SELECT id, email FROM mailbox WHERE organization_id = $1")
			.bind(organization_id)
			.fetch_all(db)
			.await
			.map_err(ApiError::internal)?;
	Ok(build_mailbox_scope(key_scope, &mailboxes))
}

/// `scopeAllowsMailbox`. A missing mailbox (thread not tied to one) is only
/// visible without restrictions.
pub fn scope_allows_mailbox(scope: &MailboxScope, mailbox_id: Option<&str>) -> bool {
	match scope {
		MailboxScope::Unrestricted => true,
		MailboxScope::Restricted { mailbox_ids, .. } => {
			mailbox_id.is_some_and(|id| !id.is_empty() && mailbox_ids.iter().any(|m| m == id))
		}
	}
}

/// `assertMailboxAllowed`: 403 unless the scope covers the mailbox.
pub fn assert_mailbox_allowed(scope: &MailboxScope, mailbox_id: Option<&str>) -> ApiResult<()> {
	if scope_allows_mailbox(scope, mailbox_id) {
		return Ok(());
	}
	let target = match mailbox_id.filter(|id| !id.is_empty()) {
		Some(id) => format!("mailbox {id}"),
		None => "this conversation".to_string(),
	};
	Err(errors::api_key_mailbox_not_allowed(&target))
}

/// `assertAddressAllowed`: for addresses that are not mailboxes, such as a
/// new mailbox or an outbound sender.
pub fn assert_address_allowed(scope: &MailboxScope, address: &str) -> ApiResult<()> {
	match scope {
		MailboxScope::Restricted { key_scope, .. } if !key_scope.allows_address(address) => Err(
			errors::api_key_mailbox_not_allowed(&normalize_address(address)),
		),
		_ => Ok(()),
	}
}

/// `listMailboxFilter`: which mailbox ids a list endpoint may return.
/// `None` = no restriction; otherwise only these ids (possibly none). An
/// explicitly requested mailbox outside the scope is a 403, not an empty
/// list. An empty `requested` counts as absent, as in JS.
pub fn list_mailbox_filter(
	scope: &MailboxScope,
	requested_mailbox_id: Option<&str>,
) -> ApiResult<Option<Vec<String>>> {
	if let Some(requested) = requested_mailbox_id.filter(|id| !id.is_empty()) {
		assert_mailbox_allowed(scope, Some(requested))?;
		return Ok(Some(vec![requested.to_string()]));
	}
	Ok(match scope {
		MailboxScope::Unrestricted => None,
		MailboxScope::Restricted { mailbox_ids, .. } => Some(mailbox_ids.clone()),
	})
}

/// `assertThreadAllowed`: 403 when the thread belongs to a mailbox outside
/// the scope. Thread routes also accept message ids, so those are checked
/// too. Unknown ids pass so the handler can return its usual 404.
pub async fn assert_thread_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	thread_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	// Dovecot-backed ids name their mailbox.
	if let Some(mailbox_id) = parse_thread_id(thread_id)
		.map(|r| r.mailbox_id)
		.or_else(|| parse_message_id(thread_id).map(|r| r.mailbox_id))
	{
		return assert_mailbox_allowed(scope, Some(&mailbox_id));
	}
	// Thread routes also take message ids.
	assert_message_allowed(db, scope, organization_id, thread_id).await
}

/// `assertThreadsAllowed`.
pub async fn assert_threads_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	thread_ids: &[String],
) -> ApiResult<()> {
	for id in thread_ids {
		assert_thread_allowed(db, scope, organization_id, id).await?;
	}
	Ok(())
}

/// `assertMessageAllowed`. Message ids are an inbound email or an outbound
/// email log: inbound messages are checked by mailbox, outbound ones by
/// sender address. Unknown ids pass so the handler can return its usual 404.
pub async fn assert_message_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	message_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	if let Some(r) = parse_message_id(message_id) {
		return assert_mailbox_allowed(scope, Some(&r.mailbox_id));
	}
	let inbound: Option<String> = sqlx::query_scalar(
		"SELECT mailbox_id FROM inbound_email WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(message_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)?;
	if let Some(mailbox_id) = inbound {
		return assert_mailbox_allowed(scope, Some(&mailbox_id));
	}
	let outbound: Option<String> = sqlx::query_scalar(
		"SELECT from_email FROM email_log WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(message_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)?;
	match outbound {
		Some(from_email) => assert_address_allowed(scope, &bare_address(&from_email)),
		None => Ok(()),
	}
}

/// `assertMessagesAllowed`.
pub async fn assert_messages_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	message_ids: &[String],
) -> ApiResult<()> {
	for id in message_ids {
		assert_message_allowed(db, scope, organization_id, id).await?;
	}
	Ok(())
}

/// A row's `mailbox_id` by id within the organization, for the checks below.
async fn owning_mailbox(
	db: &PgPool,
	table: &'static str,
	id: &str,
	organization_id: &str,
) -> ApiResult<Option<String>> {
	// `table` is one of the constants below, never request input.
	sqlx::query_scalar(&format!(
		"SELECT mailbox_id FROM {table} WHERE id = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)
}

/// `assertPendingSendAllowed`: 403 when a queued send belongs to a mailbox
/// outside the scope.
pub async fn assert_pending_send_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	pending_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	match owning_mailbox(db, "pending_outbound_email", pending_id, organization_id).await? {
		Some(mailbox_id) => assert_mailbox_allowed(scope, Some(&mailbox_id)),
		None => Ok(()),
	}
}

/// `assertDraftAllowed`.
pub async fn assert_draft_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	draft_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	match owning_mailbox(db, "compose_draft", draft_id, organization_id).await? {
		Some(mailbox_id) => assert_mailbox_allowed(scope, Some(&mailbox_id)),
		None => Ok(()),
	}
}

/// `assertLabelAllowed`.
pub async fn assert_label_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	label_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	match owning_mailbox(db, "email_label", label_id, organization_id).await? {
		Some(mailbox_id) => assert_mailbox_allowed(scope, Some(&mailbox_id)),
		None => Ok(()),
	}
}

/// `assertNoteAllowed`: 403 when the note sits on a thread outside the scope.
pub async fn assert_note_allowed(
	db: &PgPool,
	scope: &MailboxScope,
	organization_id: &str,
	note_id: &str,
) -> ApiResult<()> {
	if !scope.is_restricted() {
		return Ok(());
	}
	let thread_id: Option<String> = sqlx::query_scalar(
		"SELECT thread_id FROM thread_note WHERE id = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(note_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
	.map_err(ApiError::internal)?;
	match thread_id {
		Some(thread_id) => assert_thread_allowed(db, scope, organization_id, &thread_id).await,
		None => Ok(()),
	}
}

static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<([^>]+)>").unwrap());

/// `bareAddress`: the address from `"Name <a@b.com>"` or `a@b.com`, trimmed
/// (JS `trim`) and lowercased.
pub fn bare_address(value: &str) -> String {
	let inner = ANGLE
		.captures(value)
		.and_then(|c| c.get(1))
		.map_or(value, |m| m.as_str());
	js_trim(inner).to_lowercase()
}

#[cfg(test)]
mod tests {
	//! `test/api-key-mailbox-scope.test.ts` (senderScopeCondition is in the
	//! messages group, with the sent list).
	use reloop_service::scope::ScopeEntry;

	use super::*;

	fn mailboxes() -> Vec<MailboxAddress> {
		[
			("mbx_agent", "agent@agents.acme.com"),
			("mbx_support", "support@acme.com"),
			("mbx_billing", "Billing@Acme.com"),
		]
		.into_iter()
		.map(|(id, email)| MailboxAddress {
			id: id.into(),
			email: email.into(),
		})
		.collect()
	}

	fn entry(domain: &str, email: Option<&str>, deleted: bool) -> ScopeEntry {
		ScopeEntry {
			domain: domain.into(),
			email: email.map(Into::into),
			domain_deleted: deleted,
		}
	}

	fn domain_scope() -> SenderScope {
		SenderScope::from_entries([entry("agents.acme.com", None, false)])
	}

	fn address_scope() -> SenderScope {
		SenderScope::from_entries([entry("acme.com", Some("billing@acme.com"), false)])
	}

	fn ids(scope: &MailboxScope) -> Vec<String> {
		match scope {
			MailboxScope::Restricted { mailbox_ids, .. } => mailbox_ids.clone(),
			MailboxScope::Unrestricted => panic!("unrestricted"),
		}
	}

	#[test]
	fn an_unrestricted_key_sees_every_mailbox() {
		let scope = build_mailbox_scope(SenderScope::All, &mailboxes());
		assert!(!scope.is_restricted());
		for m in mailboxes() {
			assert!(scope_allows_mailbox(&scope, Some(&m.id)));
		}
	}

	#[test]
	fn a_domain_restricted_key_only_sees_mailboxes_on_that_domain() {
		let scope = build_mailbox_scope(domain_scope(), &mailboxes());
		assert_eq!(ids(&scope), ["mbx_agent"]);
		assert!(scope_allows_mailbox(&scope, Some("mbx_agent")));
		assert!(!scope_allows_mailbox(&scope, Some("mbx_support")));
	}

	#[test]
	fn an_address_restricted_key_matches_case_insensitively() {
		let scope = build_mailbox_scope(address_scope(), &mailboxes());
		assert_eq!(ids(&scope), ["mbx_billing"]);
	}

	#[test]
	fn a_scope_on_a_deleted_domain_allows_nothing() {
		let scope = build_mailbox_scope(
			SenderScope::from_entries([entry("agents.acme.com", None, true)]),
			&mailboxes(),
		);
		assert!(ids(&scope).is_empty());
	}

	#[test]
	fn threads_without_a_mailbox() {
		let scope = build_mailbox_scope(domain_scope(), &mailboxes());
		assert!(!scope_allows_mailbox(&scope, None));
		assert!(scope_allows_mailbox(&UNRESTRICTED, None));
	}

	#[test]
	fn assert_mailbox_allowed_cases() {
		let scope = build_mailbox_scope(domain_scope(), &mailboxes());
		assert!(assert_mailbox_allowed(&scope, Some("mbx_agent")).is_ok());
		let error = assert_mailbox_allowed(&scope, Some("mbx_support")).unwrap_err();
		assert_eq!(error.status.as_u16(), 403);
		assert_eq!(
			error.body.message,
			"API key is not allowed to access this mailbox"
		);
		assert!(error.body.why.as_deref().unwrap().contains("mbx_support"));
		assert!(error.body.fix.is_some());
		assert!(error.body.link.contains("/docs/"));
		assert!(assert_mailbox_allowed(&UNRESTRICTED, Some("mbx_support")).is_ok());
		let error = assert_mailbox_allowed(&scope, None).unwrap_err();
		assert!(
			error
				.body
				.why
				.as_deref()
				.unwrap()
				.contains("this conversation")
		);
	}

	#[test]
	fn assert_address_allowed_cases() {
		let scope = build_mailbox_scope(domain_scope(), &mailboxes());
		assert!(assert_address_allowed(&scope, "new@agents.acme.com").is_ok());
		let error = assert_address_allowed(&scope, "CEO@acme.com").unwrap_err();
		assert_eq!(error.status.as_u16(), 403);
		assert!(error.body.why.as_deref().unwrap().contains("ceo@acme.com"));
	}

	#[test]
	fn list_mailbox_filter_cases() {
		let scope = build_mailbox_scope(domain_scope(), &mailboxes());
		assert_eq!(list_mailbox_filter(&UNRESTRICTED, None).unwrap(), None);
		assert_eq!(
			list_mailbox_filter(&scope, None).unwrap(),
			Some(vec!["mbx_agent".to_string()])
		);
		assert_eq!(
			list_mailbox_filter(&scope, Some("mbx_agent")).unwrap(),
			Some(vec!["mbx_agent".to_string()])
		);
		assert_eq!(
			list_mailbox_filter(&scope, Some("mbx_support"))
				.unwrap_err()
				.status
				.as_u16(),
			403
		);
	}

	#[tokio::test]
	async fn requests_without_an_api_key_are_unrestricted() {
		// Never touches the database.
		let db = reloop_service::db::connect_lazy("postgresql://u:p@127.0.0.1:1/x").unwrap();
		assert_eq!(
			resolve_mailbox_scope(&db, "org_1", None).await.unwrap(),
			UNRESTRICTED
		);
	}

	#[test]
	fn bare_address_extracts_the_address() {
		assert_eq!(
			bare_address("Acme Billing <Billing@Acme.com>"),
			"billing@acme.com"
		);
		assert_eq!(
			bare_address(" agent@agents.acme.com "),
			"agent@agents.acme.com"
		);
	}
}
