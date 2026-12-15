//! The send pipeline: `sendEmailController` and the batch and resend
//! controllers that fan out through it.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`controller`] | `routes/mail/send-email/send-email.controllers.ts` |
//! | [`batch`] | `send-batch.controllers.ts`, `lib/batch.ts` |
//! | [`resend`] | `resend-email.controllers.ts` |
//! | [`validate`] | `model/mail.model.ts` (the TypeBox rules → 422) |
//!
//! Step order (as TS): scope (1b, B) → idempotency → sender block
//! (`reloop_send::sender_gate`) → duplicate burst (B) → plan size gate (C)
//! → credits peek (E) → outbound guard (B) → from domain (1, B) → domain
//! (2, B) → reputation (E) → suppressions (2b, B) → spam (A) → DNS (3, E)
//! → domain-age cap (E) → reserve (E) → thread headers → log (4, C) →
//! template (5, C) → tracking (5b/5c, A) → inject (6, C) → finalize (7, C).
//!
//! Tests ported: `batch.test.ts` (in [`batch`]); the route-level
//! behaviour of `auth-smoke.test.ts` is in `routes::send`.

pub mod batch;
pub mod controller;
pub(crate) mod db;
pub mod mirror;
pub mod resend;
pub mod validate;

/// Who is sending and how to inject: the parts of the TS controller
/// arguments that are the same for every email of a request
/// (`SendContext` in `send-batch.controllers.ts`).
#[derive(Debug, Clone, Default)]
pub struct SendContext {
	pub organization_id: String,
	/// The KumoMTA inject key: the caller's API key for API-key sends, the
	/// internal secret otherwise.
	pub api_key: String,
	pub api_key_id: Option<String>,
	/// The key an internal caller acts for (`x-reloop-api-key-id`).
	pub delegated_api_key_id: Option<String>,
	pub user_id: Option<String>,
	/// Forwarded to the upload service for attachment reads.
	pub cookie: Option<String>,
	/// The caller's own API key (`extractApiKey`), for the upload service.
	pub request_api_key: Option<String>,
	pub use_internal_inject: bool,
}

impl SendContext {
	/// `scopedApiKeyId(ctx)`.
	pub fn scope_key_id(&self) -> Option<&str> {
		crate::auth::scoped_api_key_id(
			self.use_internal_inject,
			self.api_key_id.as_deref(),
			self.delegated_api_key_id.as_deref(),
		)
	}
}
