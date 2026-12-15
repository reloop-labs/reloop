//! Service-level helpers more than one route group uses (the TS `lib/` and
//! `utils/` files they share). A change here is a change for every group.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`rows`] | `domain` / `domain_dns_record` rows, `findFirst({ with: dnsRecords })` |
//! | [`reserved_domains`] | `lib/reserved-domains.ts` |
//! | [`domain_formatter`] | `utils/domain-formatter.ts` |
//! | [`dkim_key`] | `utils/dkim-key-generator.ts` |
//! | [`dns_record_generator`] | `utils/dns-record-generator.ts`, `types/dns.type.ts` |
//! | [`ensure_records`] | `utils/ensure-tracking-cname.ts`, `utils/ensure-receiving-mx.ts` |
//! | [`ownership`] | `lib/domain-ownership.ts`, `@reloop/db/domain-ownership` |
//! | [`dbl`] | `@reloop/db/spamhaus-dbl` (`applySpamhausDblCheck`) |
//! | [`smtp_recipients`] | `@reloop/db/smtp-recipients` |

pub mod dbl;
pub mod dkim_key;
pub mod dns_record_generator;
pub mod domain_formatter;
pub mod ensure_records;
pub mod ownership;
pub mod reserved_domains;
pub mod rows;
pub mod smtp_recipients;
