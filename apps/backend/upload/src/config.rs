//! Environment configuration and upload limits.

use reloop_service::config::{env_or, env_parse};

pub const MAX_FILE_SIZE: usize = 10 * 1024 * 1024;

pub const ALLOWED_MIME_TYPES: &[&str] = &[
	"image/jpeg",
	"image/jpg",
	"image/png",
	"image/gif",
	"image/webp",
	"image/svg+xml",
	"application/pdf",
	"text/plain",
	"text/html",
	"text/csv",
	"application/zip",
	"application/x-zip-compressed",
	"application/octet-stream",
	"application/msword",
	"application/vnd.openxmlformats-officedocument.wordprocessingml.document",
	"application/vnd.ms-excel",
	"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
];

pub struct S3Config {
	pub endpoint: String,
	pub access_key: String,
	pub secret_key: String,
	pub bucket: String,
	pub region: String,
	pub force_path_style: bool,
}

pub struct Config {
	pub port: u16,
	pub pg_url: String,
	pub redis_url: String,
	pub base_url: String,
	pub internal_secret: String,
	pub s3: S3Config,
}

impl Config {
	pub fn from_env() -> Self {
		Self {
			port: env_parse("PORT", 8018),
			pg_url: env_or(
				"PG_URL",
				"postgresql://reloop:reloop123@localhost:5432/reloop",
			),
			redis_url: env_or("REDIS_URL", "redis://:reloop123@localhost:6379"),
			base_url: env_or("BASE_URL", "https://local.reloop.sh"),
			internal_secret: env_or(
				"RELOOP_INTERNAL_SECRET",
				"reloop_internal_secret_default_123",
			),
			s3: S3Config {
				endpoint: env_or("S3_ENDPOINT", "http://localhost:9010"),
				access_key: env_or("S3_ACCESS_KEY", "reloop"),
				secret_key: env_or("S3_SECRET_KEY", "reloop123"),
				bucket: env_or("S3_BUCKET", "reloop-uploads"),
				region: env_or("S3_REGION", "us-east-1"),
				force_path_style: env_or("S3_FORCE_PATH_STYLE", "true") == "true",
			},
		}
	}
}

impl S3Config {
	/// The endpoint as an absolute URL. A scheme-less `S3_ENDPOINT` (e.g.
	/// `s3.reloop.sh`) would otherwise resolve as a path under the app origin.
	pub fn absolute_endpoint(&self) -> String {
		let endpoint = self.endpoint.trim_end_matches('/');
		if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
			endpoint.to_string()
		} else {
			format!("https://{endpoint}")
		}
	}

	pub fn public_url(&self, key: &str) -> String {
		format!("{}/{}/{key}", self.absolute_endpoint(), self.bucket)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn s3(endpoint: &str) -> S3Config {
		S3Config {
			endpoint: endpoint.into(),
			access_key: String::new(),
			secret_key: String::new(),
			bucket: "b".into(),
			region: "us-east-1".into(),
			force_path_style: true,
		}
	}

	#[test]
	fn public_urls_are_absolute() {
		assert_eq!(
			s3("s3.reloop.sh").public_url("k"),
			"https://s3.reloop.sh/b/k"
		);
		assert_eq!(
			s3("http://localhost:9010/").public_url("k"),
			"http://localhost:9010/b/k"
		);
	}
}
