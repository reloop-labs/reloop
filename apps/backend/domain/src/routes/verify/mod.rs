//! DNS verification and forward DNS (group `verify`).
//!
//! TS: `routes/domain/verify-dns/{verify-dns.route,verify-dns.controllers}.ts`
//! and `steps/*`. The verification itself is [`service::verify_dns_record`]
//! (`verifyDNSRecordController`), which the SMTP provider delete calls too;
//! keep its signature.

pub mod db;
pub mod forward_dns;
pub mod models;
pub mod service;
pub mod verify_dns;
