//! S3-compatible object storage for uploaded files.

use aws_sdk_s3::{
	Client,
	config::{BehaviorVersion, Credentials, Region},
	primitives::ByteStream,
};
use bytes::Bytes;

use crate::config::S3Config;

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

	/// Creates the bucket when missing and makes its objects publicly readable.
	pub async fn ensure_public_bucket(&self) -> anyhow::Result<()> {
		if self.head_bucket().await.is_err() {
			tracing::info!(bucket = %self.bucket, "Bucket not found, creating it...");
			self.client
				.create_bucket()
				.bucket(&self.bucket)
				.send()
				.await?;
		}
		let policy = serde_json::json!({
			"Version": "2012-10-17",
			"Statement": [{
				"Sid": "PublicRead",
				"Effect": "Allow",
				"Principal": "*",
				"Action": ["s3:GetObject"],
				"Resource": [format!("arn:aws:s3:::{}/*", self.bucket)],
			}],
		});
		self.client
			.put_bucket_policy()
			.bucket(&self.bucket)
			.policy(policy.to_string())
			.send()
			.await?;
		tracing::info!(bucket = %self.bucket, "S3 bucket connected and set to public read");
		Ok(())
	}
}
