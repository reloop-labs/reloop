//! The send path's shared gates and helpers: what the mail API's
//! `POST /v1/send` and the domain service's SMTP log-incoming both check
//! before KumoMTA gets a message. Each module names the TS file it ports.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`psl`] | `tldts` 7.4.11 `getDomain` / `getPublicSuffix` (with `allowPrivateDomains`) |
//! | [`template_vars`] | `@reloop/db/template-vars` |
//! | [`undeliverable`] | `@reloop/db/undeliverable-recipient-domains` |
//! | [`send_source`] | `@reloop/db/email-send-source` |
//! | [`sender_gate`] | `@reloop/db/sender-gate` |
//! | [`html_to_text`] | `@reloop/db/html-to-text` |
//! | [`spam_check`], [`outbound_abuse`] | `@reloop/db/spam-check`, `outbound-abuse` |
//! | [`content_guard`] | the brand-spoof and URL-blocklist checks of the mail API's `lib/outbound-guard.ts` |
//! | [`phishing`], [`link_reputation`], [`abuse_event`] | Rust only: phishing heuristics, Spamhaus DBL / Safe Browsing link checks, the `abuse.suspected` payload |
//! | [`domain_age_cap`], [`rdap_registry`] | `@reloop/db/domain-age-cap`, `rdap-registry` |
//! | [`ensure_sending_domain_verified`], [`domain_ownership`] | `@reloop/db/ensure-sending-domain-verified`, `@reloop/db/domain-ownership` (record checks: `reloop_dns::verify`) |
//! | [`reserve_send_credits`] | `@reloop/db/reserve-send-credits` |
//!
//! `isSelfHosted` / `SELF_HOSTED_MAX_ATTACHMENT_BYTES` are in
//! `reloop_service::billing`; `api-key-scope` is `reloop_service::scope`;
//! `unsubscribe` is `reloop_service::unsubscribe`.

pub mod abuse_event;
pub mod content_guard;
pub mod domain_age_cap;
pub mod domain_ownership;
pub mod ensure_sending_domain_verified;
pub mod html_to_text;
pub mod link_reputation;
pub mod mailbox_provider;
pub mod outbound_abuse;
pub mod phishing;
pub mod psl;
pub mod rdap_registry;
pub mod reserve_send_credits;
pub mod send_source;
pub mod sender_gate;
pub mod spam_check;
pub mod template_vars;
pub mod undeliverable;

// Declared for the modules still being ported (RDAP over PinnedClient,
// ownership tokens, Rspamd); remove each once a module uses it.
use {
	base64 as _, futures_util as _, hex as _, idna as _, percent_encoding as _, rand as _,
	reloop_dns as _, reloop_service as _, reloop_webhook_delivery as _, reqwest as _, serde as _,
	serde_json as _, sha2 as _, thiserror as _, tokio as _, tracing as _,
};
