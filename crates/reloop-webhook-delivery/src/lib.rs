//! Outbound webhook delivery for Reloop's Rust services, the counterpart of
//! `@reloop/webhook-delivery` and of the webhook secret codec in
//! `@reloop/db/utils/crypto`.
//!
//! | Module | What it does | TypeScript original |
//! | --- | --- | --- |
//! | [`ssrf`] | Classifies addresses (`classify_ip`) and IPv4 shorthands (`parse_ipv4_literal`) | `ssrf.ts` |
//! | [`resolve`] | `resolve_public_target`: DNS with every answer checked | `ssrf.ts` |
//! | [`http`] | `PinnedClient`: requests to customer URLs under the SSRF rules | `http-client.ts` |
//! | [`signer`] | `Reloop-Signature` signing, verification and delivery headers | `signer.ts` |
//! | [`secret`] | `enc:<iv>:<tag>:<ct>` AES-256-GCM secret codec, fail closed | `packages/db/src/utils/crypto.ts` |
//! | [`envelope`] | `{id, type, created_at, data}` body | `envelope.ts` |
//! | [`retry`] | Retry delays and max attempts | `retry-schedule.ts`, `settings.ts` |
//! | [`settings`] | Filtering options and the outbound rate limit | `settings.ts` |
//! | [`constants`] | Queue names, header names, limits | `constants.ts` |

pub mod constants;
pub mod envelope;
pub mod http;
pub mod resolve;
pub mod retry;
pub mod secret;
pub mod settings;
pub mod signer;
pub mod ssrf;
