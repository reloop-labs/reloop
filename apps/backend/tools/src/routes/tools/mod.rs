//! One module per tool. Each phase-1 port owns its module (and may turn it
//! into a directory with `mod.rs`, `errors.rs`, `models.rs`, helpers).

pub mod auth_checker;
pub mod bimi_check;
pub mod blocklist_check;
pub mod deliverability_test;
pub mod dns_lookup;
pub mod domain_age;
pub mod domain_reputation;
pub mod email_health_check;
pub mod lookalike_watch;
pub mod spam_check;
pub mod spoof_checker;
pub mod temp_email_checker;
pub mod who_sends;
