//! One module per group of events, each listing its [`Route`]s. A handler
//! checks the payload, dedups, looks up what it must not trust from the
//! payload, renders the template and sends.

mod api_key;
mod auth;
mod billing;
mod dedicated_ip;
mod domain;
mod export;
mod organization;
mod reputation;
mod restriction;
mod startup;

use std::sync::Arc;

use reloop_service::{
	cache::RedisCache,
	mail::{SystemMail, SystemMailer},
};
use serde::Serialize;
use sqlx::PgPool;

use crate::{
	config::Config,
	render::{Template, render},
	worker::Route,
};

/// What every handler needs.
pub struct Context {
	pub config: Arc<Config>,
	pub db: PgPool,
	/// `RedisCache("email")`, for dedup keys shared with the TS worker.
	pub cache: RedisCache,
	pub mailer: Arc<dyn SystemMailer>,
	/// `appName` from `@reloop/brand`.
	pub app_name: String,
}

pub type Ctx = Arc<Context>;

impl Context {
	/// `BASE_URL` + `path`.
	pub fn url(&self, path: &str) -> String {
		format!("{}{path}", self.config.base_url)
	}

	/// Renders `template` and sends it to `to` from `<from_local>@<sender
	/// domain>`. The mailer sanitizes the display name and subject.
	pub async fn deliver(
		&self,
		template: Template,
		context: &impl Serialize,
		from_local: &str,
		display_name: &str,
		to: &str,
		subject: String,
	) -> anyhow::Result<()> {
		let rendered = render(template, context)?;
		tracing::debug!(template = template.name(), to, "Sending system email");
		self.mailer
			.send(SystemMail {
				from_local: from_local.to_string(),
				display_name: display_name.to_string(),
				to: vec![to.trim().to_string()],
				subject,
				html: rendered.html,
				text: rendered.text,
			})
			.await?;
		Ok(())
	}
}

/// Every subscription, with the TypeScript service's subjects and queues.
pub fn routes(ctx: &Ctx) -> Vec<Route> {
	[
		auth::routes(ctx),
		organization::routes(ctx),
		billing::routes(ctx),
		domain::routes(ctx),
		api_key::routes(ctx),
		export::routes(ctx),
		startup::routes(ctx),
		dedicated_ip::routes(ctx),
		reputation::routes(ctx),
		restriction::routes(ctx),
	]
	.into_iter()
	.flatten()
	.collect()
}

/// A plain `local@domain` address from a payload field, trimmed.
pub fn address(value: &Option<String>) -> Option<&str> {
	crate::models::present(value).filter(|a| reloop_service::mail::is_plain_address(a))
}

#[cfg(test)]
pub mod tests {
	use std::sync::Mutex;

	use futures_util::future::BoxFuture;
	use reloop_service::mail::SendReceipt;

	use super::*;
	use crate::subjects::{self, queues};

	/// Records what would have been sent.
	#[derive(Default)]
	pub struct FakeMailer {
		pub sent: Mutex<Vec<SystemMail>>,
	}

	impl SystemMailer for FakeMailer {
		fn send(&self, mail: SystemMail) -> BoxFuture<'_, anyhow::Result<SendReceipt>> {
			self.sent.lock().unwrap().push(mail);
			Box::pin(async { Ok(SendReceipt::default()) })
		}
	}

	/// A context whose Redis and Postgres are unreachable (lazy, never used
	/// by the pure helpers under test).
	pub fn context(mailer: Arc<FakeMailer>) -> Ctx {
		let redis = reloop_service::cache::Redis::open("redis://127.0.0.1:1").unwrap();
		Arc::new(Context {
			config: Arc::new(Config {
				port: 0,
				nats_url: String::new(),
				base_url: "https://reloop.test".into(),
				redis_url: String::new(),
				pg_url: String::new(),
			}),
			db: reloop_service::db::connect_lazy("postgresql://x:y@127.0.0.1:1/z").unwrap(),
			cache: redis.cache("email", 60),
			mailer,
			app_name: "Reloop".into(),
		})
	}

	#[tokio::test]
	async fn subjects_and_queue_groups_match_the_typescript_service() {
		let ctx = context(Arc::default());
		let mut table: Vec<(&str, &str)> =
			routes(&ctx).iter().map(|r| (r.subject, r.queue)).collect();
		table.sort_unstable();
		let mut expected = vec![
			(subjects::USER_CREATED, queues::AUTH),
			(subjects::OTP_REQUESTED, queues::AUTH),
			(subjects::SIGNIN_DETECTED, queues::AUTH),
			(subjects::INVITE_CREATED, queues::ORG),
			(subjects::ORGANIZATION_JOINED, queues::ORG),
			(subjects::API_KEY_CREATED, queues::API_KEY),
			(subjects::DOMAIN_VERIFIED, queues::DOMAIN),
			(subjects::DNS_CONFIG_REQUESTED, queues::DOMAIN),
			(subjects::CONTACT_EXPORT_READY, queues::EXPORT),
			(subjects::STARTUP_APPLICATION_APPROVED, queues::STARTUP),
			(subjects::DEDICATED_IP_OWNER_NOTIFIED, queues::DEDICATED_IP),
			(subjects::REPUTATION_NOTICE, queues::REPUTATION),
			(subjects::QUOTA_WARNING, queues::BILLING),
			(subjects::ORGANIZATION_RESTRICTED, queues::RESTRICTION),
		];
		expected.sort_unstable();
		assert_eq!(table, expected);
		// Spelled exactly as the TS queue groups.
		assert_eq!(queues::AUTH, "auth-email-worker");
		assert_eq!(queues::DEDICATED_IP, "dedicated-ip-email-worker");
		assert_eq!(
			subjects::DEDICATED_IP_OWNER_NOTIFIED,
			"sending_ip.dedicated.owner_notified"
		);
		for removed in subjects::REMOVED {
			assert!(
				table.iter().all(|(s, _)| *s != removed),
				"{removed} must not be handled"
			);
		}
	}
}
