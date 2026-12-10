//! Tests that need the local stack (Postgres, Redis, NATS) or the whole
//! router. Pure logic is tested next to its code.

mod audit;
mod credential;
mod http;
mod list;
mod scope;
mod support;
mod validation;
