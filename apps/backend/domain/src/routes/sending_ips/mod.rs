//! Dedicated sending IPs (group `sending_ips`): the list route and the
//! egress decision `/dkim-key` makes for each message.
//!
//! TS: `routes/domain/list-sending-ips/*`, `@reloop/db`'s `sending-ip.ts`
//! (`listOrganizationSendingIps`, `presentOrganizationSendingIps`,
//! `resolveOrgEgress`), `ip-warmup.ts` and `mailbox-provider.ts`. The admin
//! service's `routes/sending_ips/warmup.rs` ports most of `ip-warmup.ts`;
//! copy from it (one service may not import another).

pub mod db;
pub mod egress;
pub mod list;
pub mod mailbox_provider;
pub mod models;
pub mod warmup;
