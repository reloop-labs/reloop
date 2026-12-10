//! S3-compatible object storage for uploaded files.

use aws_sdk_s3::{
	Client,
	config::{BehaviorVersion, Credentials, Region},
	primitives::ByteStream,
};
use bytes::Bytes;

use crate::config::S3Config;

/// Prefixes whose objects are linked by public URL: this service's uploads
/// and the template service's thumbnails (`templates/<org>/<id>/thumbnail.png`).
pub const PUBLIC_PREFIXES: &[&str] = &["uploads/", "templates/"];

/// Types a browser would render as a page (script-capable). Served as
/// downloads so a public URL can't host a page on our domain.
const DOWNLOAD_ONLY_TYPES: &[&str] = &["text/html", "image/svg+xml"];

pub fn is_download_only(content_type: &str) -> bool {
	DOWNLOAD_ONLY_TYPES.contains(&content_type)
}

fn public_read_policy(bucket: &str) -> serde_json::Value {
	let resources: Vec<String> = PUBLIC_PREFIXES
		.iter()
		.map(|prefix| format!("arn:aws:s3:::{bucket}/{prefix}*"))
		.collect();
	serde_json::json!({
		"Version": "2012-10-17",
		"Statement": [{
			"Sid": "PublicRead",
			"Effect": "Allow",
			"Principal": "*",
			"Action": ["s3:GetObject"],
			"Resource": resources,
		}],
	})
}

#[derive(Clone)]
pub struct Storage {
	client: Client,
	bucket: String,
}

impl Storage {
	pub fn new(config: &S3Config) -> Self {
		let s3 = aws_sdk_s3::Config::builder()
			.behavior_version(BehaviorVersion::latest())
			.region(Region::new(config.region.clone()))
			.endpoint_url(config.absolute_endpoint())
			.credentials_provider(Credentials::new(
				&config.access_key,
				&config.secret_key,
				None,
				None,
				"upload-config",
			))
			.force_path_style(config.force_path_style)
			.build();
		Self {
			client: Client::from_conf(s3),
			bucket: config.bucket.clone(),
		}
	}

	pub async fn upload(&self, key: &str, body: Bytes, content_type: &str) -> anyhow::Result<()> {
		self.client
			.put_object()
			.bucket(&self.bucket)
			.key(key)
			.body(ByteStream::from(body))
			.content_type(content_type)
			.set_content_disposition(
				is_download_only(content_type).then(|| "attachment".to_string()),
			)
			.send()
			.await?;
		Ok(())
	}

	pub async fn download(&self, key: &str) -> anyhow::Result<Bytes> {
		let object = self
			.client
			.get_object()
			.bucket(&self.bucket)
			.key(key)
			.send()
			.await?;
		Ok(object.body.collect().await?.into_bytes())
	}

	pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
		self.client
			.delete_object()
			.bucket(&self.bucket)
			.key(key)
			.send()
			.await?;
		Ok(())
	}

	pub async fn head_bucket(&self) -> anyhow::Result<()> {
		self.client
			.head_bucket()
			.bucket(&self.bucket)
			.send()
			.await?;
		Ok(())
	}

	/// Creates the bucket when missing and makes the prefixes served by public
	/// URL readable by anyone. Everything else in the bucket stays private:
	/// other services keep private objects here too (e.g. contact exports
	/// under `exports/`). This policy replaces any existing one.
	pub async fn ensure_public_bucket(&self) -> anyhow::Result<()> {
		if self.head_bucket().await.is_err() {
			tracing::info!(bucket = %self.bucket, "Bucket not found, creating it...");
			self.client
				.create_bucket()
				.bucket(&self.bucket)
				.send()
				.await?;
		}
		self.client
			.put_bucket_policy()
			.bucket(&self.bucket)
			.policy(public_read_policy(&self.bucket).to_string())
			.send()
			.await?;
		tracing::info!(bucket = %self.bucket, prefixes = ?PUBLIC_PREFIXES, "S3 bucket connected; public read limited to prefixes");
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn policy_only_exposes_public_prefixes() {
		let policy = public_read_policy("reloop");
		let resources = policy["Statement"][0]["Resource"].as_array().unwrap();
		assert_eq!(
			resources,
			&vec![
				serde_json::json!("arn:aws:s3:::reloop/uploads/*"),
				serde_json::json!("arn:aws:s3:::reloop/templates/*"),
			]
		);
		assert!(!policy.to_string().contains("reloop/*"));
	}
}
