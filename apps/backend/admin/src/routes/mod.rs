//! One folder per route group (`routes/admin/<group>/` in TS). Each exposes
//! `router()` and `Doc`, merged in `app.rs`; a group never imports another
//! group's handlers (support's `hub` and `service`, abuse's `rules` and `service`, and
//! spam's risk scores are the shared surface).

pub mod abuse;
pub mod audit;
pub mod credits;
pub mod domains;
pub mod emails;
pub mod inbound;
pub mod landing;
pub mod organizations;
pub mod overview;
pub mod search;
pub mod sending_ips;
pub mod spam;
pub mod startup_applications;
pub mod support;
pub mod suppressions;
pub mod suspects;
pub mod users;
