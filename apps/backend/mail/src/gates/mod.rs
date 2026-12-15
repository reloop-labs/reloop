//! Quota, reputation, live DNS and domain-age gates. Most of the logic is
//! shared with the domain service's SMTP log-incoming, so it lives in
//! `crates/reloop-send` (`reserve_send_credits`, `domain_age_cap`,
//! `rdap_registry`, `ensure_sending_domain_verified`, `domain_ownership`)
//! and is adapted here.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`credits`] | `lib/credits-gate.ts` (+ `@reloop/db/reserve-send-credits`) |
//! | [`reputation`] | `lib/reputation-guard.ts` (+ `reloop_send::sender_gate`, ported) |
//! | [`dns_health`] | `steps/step-3-check-dns.ts` (+ `@reloop/db/ensure-sending-domain-verified`) |
//! | [`domain_age`] | `@reloop/db/domain-age-cap` `checkDomainAgeDailyCap` |

pub mod credits;
pub mod dns_health;
pub mod domain_age;
pub mod reputation;
