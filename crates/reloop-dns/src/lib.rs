//! DNS for Reloop's Rust services.
//!
//! | Module | What it does | TypeScript original |
//! | --- | --- | --- |
//! | [`resolver`] | [`DnsResolver`]: hickory over explicit (public) servers, typed [`Lookup`] outcomes, private answers dropped, deadlines, bounded concurrency, TTL-capped cache | `tools/src/lib/{dns-txt,public-dns}.ts`, `@reloop/dns/resolver` |
//! | [`filter`] | Which IPs / hostnames may be reported or connected to (NAT64, 6to4, Teredo, metadata, `*.internal`, single labels...) | `tools/src/lib/ssrf.ts` |
//! | [`name`] | `normalize_domain`, plausibility checks, `candidate_zones`, reverse names, resolver lists | `tools/src/lib/domain.ts`, `@reloop/dns/authoritative` |
//! | [`txt`] | `flatten_txt`, `find_records_by_prefix`, `parse_txt_tags` | `tools/src/lib/{dns-txt,txt-tags}.ts` |
//! | [`budget`] | [`GlobalBudget`]: Redis per-window cost budget (DNS fails open, spend fails closed) | `tools/src/lib/fanout.ts` |
//! | [`psl`] | Public suffixes and registrable domains exactly as `tldts` computes them | `tldts` |
//! | [`verify`] | Domain record checks (zone nameservers + recursive): SPF, DKIM, DMARC, MX, CNAME, ownership TXT | `@reloop/dns/{verify-records,authoritative,is-local}` |
//!
//! Outbound HTTP to hosts named in DNS (BIMI logos, RDAP, link probes) goes
//! through `reloop_webhook_delivery::http::PinnedClient`, which applies the
//! same address rules at connect time; this crate only resolves names.

pub mod budget;
pub mod filter;
pub mod name;
pub mod psl;
pub mod resolver;
pub mod txt;
pub mod verify;

pub use budget::{BudgetError, GlobalBudget};
/// Record types and raw record data, for [`DnsResolver::records`].
pub use hickory_resolver::proto::rr::{RData, RecordType, rdata};
pub use resolver::{DnsFailure, DnsResolver, Lookup, MxRecord, ResolverSettings, SoaRecord};
