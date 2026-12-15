//! Bring-your-own SMTP relays (group `smtp_providers`), plus the internal
//! `/smtp-relay` KumoMTA reads them through.
//!
//! TS: `routes/smtp-provider/*`, `routes/kumomta/smtp-relay/*`,
//! `lib/smtp-provider.ts` (`provider.rs`, SMTP via `lettre` in `smtp.rs`),
//! `lib/relay-domain.ts` (`relay_domain.rs`), `model/smtp-provider.model.ts`.
//! Tests to port: `test/smtp-provider.test.ts`,
//! `test/smtp-provider-rebinding.test.ts`, `test/relay-domain.test.ts`.

pub mod create;
pub mod db;
pub mod delete;
pub mod list;
pub mod models;
pub mod provider;
pub mod relay_domain;
pub mod send_test;
pub mod smtp;
pub mod smtp_relay;
pub mod test;
pub mod update;

#[cfg(test)]
mod tests;
