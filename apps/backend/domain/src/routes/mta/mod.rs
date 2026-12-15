//! KumoMTA / Dovecot internal endpoints (group `mta`), all hidden from
//! OpenAPI.
//!
//! TS: `routes/kumomta/{verify,smtp-auth,imap-auth,dkim-key,log-incoming,
//! store-raw,check-recipient}/*`. The send gates log-incoming runs are in
//! `reloop_send` (shared with the mail service); its `simpleParser` is
//! [`mailparser`]. Tests ported: `test/check-recipient.test.ts`,
//! `test/check-recipient-guard.test.ts` (in `check_recipient`),
//! `test/dkim-key-auth.test.ts` and `test/auth-smoke.test.ts` (in `tests`).

pub mod check_recipient;
pub mod check_recipient_guard;
pub mod db;
pub mod dkim_key;
pub mod imap_auth;
pub mod log_incoming;
pub mod mailparser;
pub mod models;
pub mod smtp_auth;
pub mod store_raw;
pub mod verify;

#[cfg(test)]
mod tests;
