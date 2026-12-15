//! Domain CRUD and nameservers (group `domains`).
//!
//! TS: `routes/domain/{create-domain,list-domains,get-domain,update-domain,
//! delete-domain,get-domain-nameserver}`, `lib/domain-quota.ts`,
//! `utils/domain-feature-update.ts`, `model/domain.model.ts`,
//! `model/dns.model.ts` (nameservers), `types/*`. Tests to port:
//! `test/domain-quota.test.ts`, `test/domain-feature-update.test.ts`.

pub mod create;
pub mod db;
pub mod delete;
pub mod feature_update;
pub mod get;
pub mod list;
pub mod models;
pub mod nameservers;
pub mod quota;
pub mod raw;
pub mod respond;
pub mod update;

#[cfg(test)]
mod tests;
