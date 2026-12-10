//! Shared runtime for Reloop's Rust backend services.
//!
//! Mirrors `@reloop/auth/middleware` and `@reloop/cache` so Rust and Bun
//! services share Redis keys, cache formats, rate-limit buckets and the
//! `ApiError` response shape.

pub mod auth;
pub mod bus;
pub mod cache;
pub mod config;
pub mod cron;
pub mod db;
pub mod error;
pub mod http;
pub mod middleware;
pub mod openapi;
pub mod pagination;
pub mod server;
pub mod telemetry;

pub use error::{ApiError, ApiResult};
