//! S3-compatible object storage from the shared `S3_*` env vars (feature
//! `s3`): a client builder, streamed reads, a streaming multipart writer
//! and prefix cleanup. The counterpart of the `@aws-sdk/client-s3` code in
//! contacts' `lib/s3.ts` and `lib/export-storage.ts`.
//!
//! Only `upload` sets the bucket policy (see RUST.md). Everything outside
//! its public prefixes, such as `exports/`, is private: never hand out a
//! public URL for objects written here.

use std::{io, sync::Arc};

use aws_sdk_s3::{
	Client,
	config::{BehaviorVersion, Credentials, Region},
	primitives::ByteStream,
	types::{CompletedMultipartUpload, CompletedPart, Delete, ObjectIdentifier},
};
use axum::body::Bytes;
use chrono::{DateTime, Utc};
use futures_util::Stream;

use crate::config::{env_opt, env_or};

/// S3's minimum size for every multipart part except the last.
pub const MIN_PART_BYTES: usize = 5 * 1024 * 1024;
/// S3's maximum number of parts in one upload.
pub const MAX_PARTS: usize = 10_000;

/// `S3_*` settings, with the TS services' defaults (the local MinIO).
#[derive(Clone)]
pub struct S3Config {
	pub endpoint: String,
	pub access_key: String,
	pub secret_key: String,
	pub bucket: String,
	pub region: String,
	pub force_path_style: bool,
	/// Base URL of public links (`S3_PUBLIC_URL`) when the endpoint cannot
	/// serve them, e.g. a custom domain on Cloudflare R2.
	pub public_url: Option<String>,
}

impl std::fmt::Debug for S3Config {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("S3Config")
			.field("endpoint", &self.endpoint)
			.field("bucket", &self.bucket)
			.field("region", &self.region)
			.field("force_path_style", &self.force_path_style)
			.field("public_url", &self.public_url)
			.finish_non_exhaustive()
	}
}

impl S3Config {
	pub fn from_env() -> Self {
		Self {
			endpoint: env_or("S3_ENDPOINT", "http://localhost:9010"),
			access_key: env_or("S3_ACCESS_KEY", "reloop"),
			secret_key: env_or("S3_SECRET_KEY", "reloop123"),
			bucket: env_or("S3_BUCKET", "reloop-uploads"),
			region: env_or("S3_REGION", "us-east-1"),
			force_path_style: env_or("S3_FORCE_PATH_STYLE", "true") == "true",
			public_url: env_opt("S3_PUBLIC_URL"),
		}
	}

	/// The endpoint as an absolute URL (a scheme-less `S3_ENDPOINT` such as
	/// `s3.reloop.sh` means https).
	pub fn absolute_endpoint(&self) -> String {
		absolute_url(&self.endpoint)
	}

	/// The link to an object under a public prefix: `S3_PUBLIC_URL/<key>`
	/// when set (that URL already points at the bucket), otherwise
	/// `S3_ENDPOINT/<bucket>/<key>`.
	pub fn public_object_url(&self, key: &str) -> String {
		match self.public_url.as_deref() {
			Some(url) if !url.is_empty() => format!("{}/{key}", absolute_url(url)),
			_ => format!("{}/{}/{key}", self.absolute_endpoint(), self.bucket),
		}
	}
}

/// `url` without trailing slashes, as https when it has no scheme.
fn absolute_url(url: &str) -> String {
	let url = url.trim_end_matches('/');
	if url.starts_with("http://") || url.starts_with("https://") {
		url.to_string()
	} else {
		format!("https://{url}")
	}
}

/// A client bound to one bucket. Cheap to clone. Building it does no I/O.
#[derive(Clone)]
pub struct S3Storage {
	client: Client,
	bucket: Arc<str>,
}

impl S3Storage {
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
				"reloop-s3-env",
			))
			.force_path_style(config.force_path_style)
			.build();
		Self {
			client: Client::from_conf(s3),
			bucket: config.bucket.as_str().into(),
		}
	}

	pub fn bucket(&self) -> &str {
		&self.bucket
	}

	/// The underlying SDK client, for calls this module does not wrap.
	pub fn client(&self) -> &Client {
		&self.client
	}

	/// Reachability check for `/health` and startup logs.
	pub async fn head_bucket(&self) -> anyhow::Result<()> {
		self.client
			.head_bucket()
			.bucket(&*self.bucket)
			.send()
			.await?;
		Ok(())
	}

	pub async fn put(&self, key: &str, body: Bytes, content_type: &str) -> anyhow::Result<()> {
		self.client
			.put_object()
			.bucket(&*self.bucket)
			.key(key)
			.body(ByteStream::from(body))
			.content_type(content_type)
			.send()
			.await?;
		Ok(())
	}

	/// [`Self::put`] with a `Cache-Control` header, for objects served from
	/// a public prefix (e.g. template thumbnails, `public, max-age=31536000`).
	pub async fn put_with_cache_control(
		&self,
		key: &str,
		body: Bytes,
		content_type: &str,
		cache_control: &str,
	) -> anyhow::Result<()> {
		self.client
			.put_object()
			.bucket(&*self.bucket)
			.key(key)
			.body(ByteStream::from(body))
			.content_type(content_type)
			.cache_control(cache_control)
			.send()
			.await?;
		Ok(())
	}

	/// The object's bytes as a stream, for `axum::body::Body::from_stream`,
	/// so a large file is never buffered. Fails (before any byte is sent)
	/// when the object does not exist.
	pub async fn get_stream(
		&self,
		key: &str,
	) -> anyhow::Result<impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static> {
		let object = self
			.client
			.get_object()
			.bucket(&*self.bucket)
			.key(key)
			.send()
			.await?;
		Ok(futures_util::stream::unfold(
			object.body,
			|mut body| async move {
				match body.next().await? {
					Ok(chunk) => Some((Ok(chunk), body)),
					Err(error) => Some((Err(io::Error::other(error)), body)),
				}
			},
		))
	}

	pub async fn delete(&self, key: &str) -> anyhow::Result<()> {
		self.client
			.delete_object()
			.bucket(&*self.bucket)
			.key(key)
			.send()
			.await?;
		Ok(())
	}

	/// Deletes objects under `prefix` last modified before `cutoff` whose
	/// key passes `deletable` (pass a strict pattern: only keys this service
	/// wrote). Returns how many were deleted.
	pub async fn delete_older_than(
		&self,
		prefix: &str,
		cutoff: DateTime<Utc>,
		deletable: impl Fn(&str) -> bool,
	) -> anyhow::Result<usize> {
		let cutoff = cutoff.timestamp();
		let mut deleted = 0;
		let mut continuation: Option<String> = None;
		loop {
			let page = self
				.client
				.list_objects_v2()
				.bucket(&*self.bucket)
				.prefix(prefix)
				.max_keys(1000)
				.set_continuation_token(continuation.take())
				.send()
				.await?;
			let expired = page
				.contents()
				.iter()
				.filter(|object| {
					object.key().is_some_and(&deletable)
						&& object.last_modified().is_some_and(|at| at.secs() < cutoff)
				})
				.filter_map(|object| {
					ObjectIdentifier::builder()
						.set_key(object.key.clone())
						.build()
						.ok()
				})
				.collect::<Vec<_>>();
			if !expired.is_empty() {
				let count = expired.len();
				self.client
					.delete_objects()
					.bucket(&*self.bucket)
					.delete(
						Delete::builder()
							.set_objects(Some(expired))
							.quiet(true)
							.build()?,
					)
					.send()
					.await?;
				deleted += count;
			}
			match (page.is_truncated(), page.next_continuation_token) {
				(Some(true), Some(token)) => continuation = Some(token),
				_ => return Ok(deleted),
			}
		}
	}

	/// A writer that uploads `key` as it is written, holding at most about
	/// one part ([`MIN_PART_BYTES`]) in memory.
	pub fn multipart(
		&self,
		key: impl Into<String>,
		content_type: impl Into<String>,
	) -> MultipartWriter {
		MultipartWriter {
			storage: self.clone(),
			key: key.into(),
			content_type: content_type.into(),
			part_size: MIN_PART_BYTES,
			buffer: Vec::new(),
			upload_id: None,
			parts: Vec::new(),
			written: 0,
		}
	}
}

/// Streams an object to S3 in parts (`CsvExportUpload` in TS). Files
/// smaller than one part go up as one `PutObject` on [`Self::complete`].
///
/// Call [`Self::complete`] or, on any failure, [`Self::abort`]: a writer
/// dropped mid-upload leaves its parts in the bucket until a lifecycle rule
/// for incomplete uploads removes them.
pub struct MultipartWriter {
	storage: S3Storage,
	key: String,
	content_type: String,
	part_size: usize,
	buffer: Vec<u8>,
	upload_id: Option<String>,
	parts: Vec<CompletedPart>,
	written: u64,
}

impl MultipartWriter {
	/// Bytes accepted so far.
	pub fn written(&self) -> u64 {
		self.written
	}

	pub fn key(&self) -> &str {
		&self.key
	}

	pub async fn write(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
		self.buffer.extend_from_slice(bytes);
		self.written += bytes.len() as u64;
		if self.buffer.len() >= self.part_size {
			self.flush_part().await?;
		}
		Ok(())
	}

	async fn flush_part(&mut self) -> anyhow::Result<()> {
		anyhow::ensure!(
			self.parts.len() < MAX_PARTS,
			"multipart upload exceeds {MAX_PARTS} parts"
		);
		let s3 = &self.storage;
		let upload_id = match &self.upload_id {
			Some(id) => id.clone(),
			None => {
				let created = s3
					.client
					.create_multipart_upload()
					.bucket(&*s3.bucket)
					.key(&self.key)
					.content_type(&self.content_type)
					.send()
					.await?;
				let id = created
					.upload_id
					.ok_or_else(|| anyhow::anyhow!("S3 returned no UploadId"))?;
				self.upload_id = Some(id.clone());
				id
			}
		};
		let part_number = i32::try_from(self.parts.len() + 1)?;
		let body = std::mem::take(&mut self.buffer);
		let result = s3
			.client
			.upload_part()
			.bucket(&*s3.bucket)
			.key(&self.key)
			.upload_id(upload_id)
			.part_number(part_number)
			.body(ByteStream::from(body))
			.send()
			.await?;
		let e_tag = result
			.e_tag
			.ok_or_else(|| anyhow::anyhow!("S3 returned no ETag for part {part_number}"))?;
		self.parts.push(
			CompletedPart::builder()
				.e_tag(e_tag)
				.part_number(part_number)
				.build(),
		);
		Ok(())
	}

	/// Finishes the object. Returns its size in bytes.
	pub async fn complete(mut self) -> anyhow::Result<u64> {
		let Some(upload_id) = self.upload_id.clone() else {
			let body = Bytes::from(std::mem::take(&mut self.buffer));
			self.storage
				.put(&self.key, body, &self.content_type)
				.await?;
			return Ok(self.written);
		};
		if !self.buffer.is_empty() {
			self.flush_part().await?;
		}
		let s3 = &self.storage;
		s3.client
			.complete_multipart_upload()
			.bucket(&*s3.bucket)
			.key(&self.key)
			.upload_id(upload_id)
			.multipart_upload(
				CompletedMultipartUpload::builder()
					.set_parts(Some(std::mem::take(&mut self.parts)))
					.build(),
			)
			.send()
			.await?;
		Ok(self.written)
	}

	/// Best effort: drops the uploaded parts so a failed upload leaves
	/// nothing behind.
	pub async fn abort(mut self) {
		self.buffer = Vec::new();
		let Some(upload_id) = self.upload_id.take() else {
			return;
		};
		let s3 = &self.storage;
		if let Err(error) = s3
			.client
			.abort_multipart_upload()
			.bucket(&*s3.bucket)
			.key(&self.key)
			.upload_id(upload_id)
			.send()
			.await
		{
			tracing::warn!(error = %error, "Failed to abort multipart upload");
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn config(endpoint: &str) -> S3Config {
		S3Config {
			endpoint: endpoint.into(),
			access_key: "k".into(),
			secret_key: "very-secret".into(),
			bucket: "b".into(),
			region: "us-east-1".into(),
			force_path_style: true,
			public_url: None,
		}
	}

	fn public_url(public_url: Option<&str>) -> String {
		S3Config {
			public_url: public_url.map(Into::into),
			..config("https://s3.example.com")
		}
		.public_object_url("k")
	}

	#[test]
	fn endpoints_are_absolute() {
		assert_eq!(
			config("s3.reloop.sh").absolute_endpoint(),
			"https://s3.reloop.sh"
		);
		assert_eq!(
			config("http://localhost:9010/").absolute_endpoint(),
			"http://localhost:9010"
		);
	}

	#[test]
	fn public_urls_default_to_the_endpoint_and_bucket() {
		assert_eq!(public_url(None), "https://s3.example.com/b/k");
		assert_eq!(public_url(Some("")), "https://s3.example.com/b/k");
	}

	#[test]
	fn public_urls_use_s3_public_url_without_the_bucket() {
		for base in [
			"https://files.example.com",
			"https://files.example.com/",
			"files.example.com",
		] {
			assert_eq!(public_url(Some(base)), "https://files.example.com/k");
		}
		assert_eq!(
			public_url(Some("http://localhost:9010/files/")),
			"http://localhost:9010/files/k"
		);
	}

	#[tokio::test]
	async fn the_client_ignores_s3_public_url() {
		use aws_sdk_s3::presigning::PresigningConfig;

		let config = S3Config {
			public_url: Some("https://files.example.com".into()),
			..config("https://s3.example.com")
		};
		let request = S3Storage::new(&config)
			.client()
			.get_object()
			.bucket("b")
			.key("k")
			.presigned(PresigningConfig::expires_in(std::time::Duration::from_secs(60)).unwrap())
			.await
			.unwrap();
		assert!(request.uri().starts_with("https://s3.example.com/b/k?"));
	}

	#[test]
	fn debug_never_prints_credentials() {
		let printed = format!("{:?}", config("x"));
		assert!(!printed.contains("very-secret"));
		assert!(!printed.contains("access_key"));
	}

	/// Against the local MinIO: a multipart object round-trips and cleanup
	/// only touches matching keys. Skipped when MinIO is not running.
	#[tokio::test]
	async fn multipart_roundtrip_against_local_minio() {
		use futures_util::StreamExt;

		let storage = S3Storage::new(&S3Config::from_env());
		if tokio::time::timeout(std::time::Duration::from_secs(3), storage.head_bucket())
			.await
			.map_or(true, |r| r.is_err())
		{
			eprintln!("skipping: local S3 not reachable");
			return;
		}
		let prefix = format!("test-reloop-service/{}/", std::process::id());
		let big = format!("{prefix}big.csv");
		let small = format!("{prefix}small.csv");

		let mut writer = storage.multipart(big.clone(), "text/csv; charset=utf-8");
		let line = vec![b'x'; 1024 * 1024];
		for _ in 0..6 {
			writer.write(&line).await.unwrap();
		}
		assert_eq!(writer.complete().await.unwrap(), 6 * 1024 * 1024);

		let mut writer = storage.multipart(small.clone(), "text/csv");
		writer.write(b"a,b\n").await.unwrap();
		writer.complete().await.unwrap();

		let mut total = 0;
		let mut stream = Box::pin(storage.get_stream(&big).await.unwrap());
		while let Some(chunk) = stream.next().await {
			total += chunk.unwrap().len();
		}
		assert_eq!(total, 6 * 1024 * 1024);
		assert!(
			storage
				.get_stream(&format!("{prefix}missing"))
				.await
				.is_err()
		);

		let future = Utc::now() + chrono::Duration::hours(1);
		let deleted = storage
			.delete_older_than(&prefix, future, |key| key.ends_with("small.csv"))
			.await
			.unwrap();
		assert_eq!(deleted, 1);
		assert!(storage.get_stream(&small).await.is_err());
		storage.delete(&big).await.unwrap();

		// An aborted upload leaves no object.
		let mut writer = storage.multipart(format!("{prefix}aborted.csv"), "text/csv");
		writer.write(&vec![0u8; MIN_PART_BYTES]).await.unwrap();
		writer.abort().await;
		assert!(
			storage
				.get_stream(&format!("{prefix}aborted.csv"))
				.await
				.is_err()
		);
	}
}
