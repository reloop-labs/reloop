//! Shared runtime for Reloop's Rust backend services.
//!
//! Mirrors `@reloop/auth/middleware` and `@reloop/cache` so Rust and Bun
//! services share Redis keys, cache formats, rate-limit buckets and the
//! `ApiError` response shape.

pub mod audit;
pub mod auth;
pub mod billing;
pub mod brand;
pub mod bus;
pub mod cache;
pub mod config;
pub mod cron;
pub mod db;
pub mod email_address;
pub mod error;
pub mod health;
pub mod http;
pub mod jobs;
pub mod kumomta;
pub mod mail;
pub mod membership;
pub mod middleware;
pub mod openapi;
pub mod org_plan;
pub mod pagination;
pub mod pricing;
pub mod redact;
#[cfg(feature = "s3")]
pub mod s3;
pub mod scope;
pub mod server;
pub mod shutdown;
pub mod signed_token;
pub mod sse;
pub mod telemetry;
pub mod unsubscribe;
pub mod ws;

pub use error::{ApiError, ApiResult};
