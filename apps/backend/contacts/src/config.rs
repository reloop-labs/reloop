//! Environment configuration. Names and defaults are the ones the TypeScript
//! service used (`contacts.config.ts`), so existing `.env` files keep
//! working.

use reloop_service::{
	config::{env_opt, env_or, env_parse},
	s3::S3Config,
	unsubscribe,
};

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	pub base_url: String,
	pub node_env: String,
	pub nats_url: String,
	/// Signs preference and one-click unsubscribe tokens. Shared with mail,
	/// campaigns and workflow, which issue them.
	pub preferences_secret: String,
	/// Signs emailed export download links. Falls back to
	/// `PREFERENCES_SECRET` as in TS.
	pub export_download_secret: String,
	pub s3: S3Config,
	/// `S3_PRIVATE_BUCKET`: where emailed exports go when `S3_BUCKET` is
	/// readable by anyone as a whole (Cloudflare R2).
	pub s3_private_bucket: Option<String>,
}

impl std::fmt::Debug for Config {
	/// Never prints secrets or connection strings (they carry passwords).
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Config")
			.field("port", &self.port)
			.field("base_url", &self.base_url)
			.field("node_env", &self.node_env)
			.field("s3", &self.s3)
			.field("s3_private_bucket", &self.s3_private_bucket)
			.finish_non_exhaustive()
	}
}

impl Config {
	pub fn from_env() -> Self {
		let preferences_secret = env_or("PREFERENCES_SECRET", unsubscribe::DEFAULT_SECRET);
		Self {
			port: env_parse("PORT", 8014),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			node_env: env_or("NODE_ENV", "development"),
			nats_url: env_or("NATS_URL", "nats://localhost:4222"),
			export_download_secret: env_opt("EXPORT_DOWNLOAD_SECRET")
				.unwrap_or_else(|| preferences_secret.clone()),
			preferences_secret,
			s3: S3Config::from_env(),
			s3_private_bucket: env_opt("S3_PRIVATE_BUCKET"),
		}
	}

	pub fn is_production(&self) -> bool {
		self.node_env == "production"
	}

	/// Boot checks. In production neither secret may be the public default:
	/// anyone with this repository could forge unsubscribes or download
	/// links. (TS refused only the preferences default; an export secret
	/// left unset inherits it, so it is covered by the same check.)
	pub fn validate(&self) -> anyhow::Result<()> {
		unsubscribe::validate_secret(&self.preferences_secret)?;
		anyhow::ensure!(
			!self.export_download_secret.is_empty(),
			"EXPORT_DOWNLOAD_SECRET is empty"
		);
		anyhow::ensure!(
			!(self.is_production() && self.export_download_secret == unsubscribe::DEFAULT_SECRET),
			"EXPORT_DOWNLOAD_SECRET is the public default; set PREFERENCES_SECRET or EXPORT_DOWNLOAD_SECRET"
		);
		Ok(())
	}

	/// The audit log's `environment` field.
	pub fn environment(&self) -> &'static str {
		if self.is_production() {
			"production"
		} else {
			"development"
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn config(preferences: &str, export: &str, node_env: &str) -> Config {
		Config {
			port: 8014,
			pg_url: "postgresql://u:pw-secret@h/db".into(),
			redis_url: String::new(),
			base_url: String::new(),
			node_env: node_env.into(),
			nats_url: String::new(),
			preferences_secret: preferences.into(),
			export_download_secret: export.into(),
			s3: S3Config::from_env(),
			s3_private_bucket: None,
		}
	}

	#[test]
	fn empty_secrets_are_refused() {
		assert!(config("", "x", "development").validate().is_err());
		assert!(config("x", "", "development").validate().is_err());
		assert!(config("x", "y", "development").validate().is_ok());
	}

	#[test]
	fn debug_hides_secrets_and_urls() {
		let printed = format!("{:?}", config("pref-secret", "export-secret", "production"));
		for secret in ["pref-secret", "export-secret", "pw-secret"] {
			assert!(!printed.contains(secret), "{printed}");
		}
	}
}
