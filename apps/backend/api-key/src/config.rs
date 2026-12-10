//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used, so existing `.env` files keep working.

use reloop_service::config::{env_or, env_parse};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	pub base_url: String,
	pub node_env: String,
	pub nats_url: String,
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8012),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			node_env: env_or("NODE_ENV", "development"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
		}
	}

	/// The audit log's `environment` field.
	pub fn environment(&self) -> &'static str {
		if self.node_env == "production" {
			"production"
		} else {
			"development"
		}
	}
}
