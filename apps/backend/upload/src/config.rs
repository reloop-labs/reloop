//! Environment configuration and upload limits.

use reloop_service::{
	config::{env_or, env_parse},
	s3::S3Config,
};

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
			s3: S3Config::from_env(),
		}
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
			public_url: None,
		}
	}

	#[test]
	fn public_urls_are_absolute() {
		assert_eq!(
			s3("s3.reloop.sh").public_object_url("k"),
			"https://s3.reloop.sh/b/k"
		);
		assert_eq!(
			s3("http://localhost:9010/").public_object_url("k"),
			"http://localhost:9010/b/k"
		);
	}

	#[test]
	fn public_urls_use_s3_public_url_when_set() {
		let url = |public_url: Option<&str>| {
			S3Config {
				public_url: public_url.map(Into::into),
				..s3("https://s3.example.com")
			}
			.public_object_url("k")
		};
		assert_eq!(url(None), "https://s3.example.com/b/k");
		assert_eq!(url(Some("")), "https://s3.example.com/b/k");
		assert_eq!(
			url(Some("https://files.example.com")),
			"https://files.example.com/k"
		);
		assert_eq!(
			url(Some("https://files.example.com/")),
			"https://files.example.com/k"
		);
		assert_eq!(
			url(Some("files.example.com")),
			"https://files.example.com/k"
		);
	}
}
