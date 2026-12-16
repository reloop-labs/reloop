//! Bus subjects this service handles, spelled exactly as in
//! `packages/bus/src/events.ts`, and their queue groups.
//!
//! The queue groups are the TypeScript service's, byte for byte: during the
//! cutover the Bun and Rust workers sit in the same groups, so NATS gives
//! each message to exactly one of them and nothing is lost or doubled.

pub const USER_CREATED: &str = "user.created";
pub const OTP_REQUESTED: &str = "otp.requested";
pub const SIGNIN_DETECTED: &str = "signin.detected";
pub const INVITE_CREATED: &str = "invite.created";
pub const ORGANIZATION_JOINED: &str = "organization.joined";
pub const API_KEY_CREATED: &str = "api_key.created";
pub const DOMAIN_VERIFIED: &str = "domain.verified";
pub const DNS_CONFIG_REQUESTED: &str = "dns_config.requested";
pub const CONTACT_EXPORT_READY: &str = "contact.export_ready";
pub const STARTUP_APPLICATION_APPROVED: &str = "startup.application.approved";
pub const DEDICATED_IP_OWNER_NOTIFIED: &str = "sending_ip.dedicated.owner_notified";
pub const REPUTATION_NOTICE: &str = "reputation.notice";
pub const QUOTA_WARNING: &str = "quota.warning";
pub const ORGANIZATION_RESTRICTED: &str = "organization.restricted";

/// Subjects the TypeScript service once handled and this one deliberately
/// does not. Nothing publishes them, and NATS is unauthenticated, so their
/// handlers only let anyone on the network send platform-branded mail
/// (`email.send_test` even with an arbitrary From and body).
#[cfg(test)]
pub const REMOVED: [&str; 3] = ["payment.failed", "trial.ending", "email.send_test"];

pub mod queues {
	pub const AUTH: &str = "auth-email-worker";
	pub const ORG: &str = "org-email-worker";
	pub const API_KEY: &str = "api-key-email-worker";
	pub const DOMAIN: &str = "domain-email-worker";
	pub const EXPORT: &str = "export-email-worker";
	pub const STARTUP: &str = "startup-email-worker";
	pub const DEDICATED_IP: &str = "dedicated-ip-email-worker";
	pub const REPUTATION: &str = "reputation-email-worker";
	pub const BILLING: &str = "billing-email-worker";
	/// New in Rust (no TS counterpart).
	pub const RESTRICTION: &str = "restriction-email-worker";
}
