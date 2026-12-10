//! Tests that need the local stack (Postgres, Redis, NATS) or the whole
//! router, for the HTTP side and `ingest/`. Pure logic is tested next to
//! its code.

mod emails;
mod http;
mod ingest;
mod logs;
mod onboarding;
mod scope;
mod support;
mod ws;
