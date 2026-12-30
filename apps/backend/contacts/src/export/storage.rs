//! Where emailed export files live in S3 (`lib/export-storage.ts`). The
//! I/O (streamed multipart upload, streamed download, sweep) is
//! `reloop_service::s3::S3Storage`; this module owns the keys and the
//! bucket. Objects live under the private `exports/` prefix (see `upload`'s
//! `PUBLIC_PREFIXES`) of `S3_PRIVATE_BUCKET`, or of `S3_BUCKET` when unset.

use std::io;

use axum::body::Bytes;
use chrono::{DateTime, Utc};
use futures_util::Stream;
use reloop_service::s3::{MultipartWriter, S3Config, S3Storage};

pub const PREFIX: &str = "exports/";
pub const CONTENT_TYPE: &str = "text/csv; charset=utf-8";

/// `exports/<org>/<exportId>.csv`.
pub fn file_key(organization_id: &str, export_id: &str) -> String {
	format!("{PREFIX}{organization_id}/{export_id}.csv")
}

/// Only keys written by [`file_key`] are ever deleted by the sweep:
/// `^exports/[^/]+/exp_[A-Za-z0-9]+\.csv$`.
pub fn is_export_key(key: &str) -> bool {
	let Some(rest) = key.strip_prefix(PREFIX) else {
		return false;
	};
	let Some((org, file)) = rest.split_once('/') else {
		return false;
	};
	let Some(id) = file.strip_suffix(".csv") else {
		return false;
	};
	!org.is_empty() && super::token::is_export_id(id)
}

/// The bucket exports are written to, and the shared one when that differs.
#[derive(Clone)]
pub struct ExportStorage {
	current: S3Storage,
	/// `S3_BUCKET`, for exports written before `S3_PRIVATE_BUCKET` was set:
	/// still downloadable, and swept when they expire.
	previous: Option<S3Storage>,
}

impl ExportStorage {
	pub fn new(config: &S3Config, private_bucket: Option<&str>) -> Self {
		let shared = S3Storage::new(config);
		match private_bucket {
			Some(bucket) if bucket != config.bucket => Self {
				current: S3Storage::new(&S3Config {
					bucket: bucket.into(),
					..config.clone()
				}),
				previous: Some(shared),
			},
			_ => Self {
				current: shared,
				previous: None,
			},
		}
	}

	/// The bucket new exports are written to.
	pub fn bucket(&self) -> &str {
		self.current.bucket()
	}

	pub async fn head_bucket(&self) -> anyhow::Result<()> {
		self.current.head_bucket().await
	}

	pub fn multipart(&self, key: String, content_type: &str) -> MultipartWriter {
		self.current.multipart(key, content_type)
	}

	pub async fn get_stream(
		&self,
		key: &str,
	) -> anyhow::Result<impl Stream<Item = Result<Bytes, io::Error>> + Send + 'static> {
		match (self.current.get_stream(key).await, &self.previous) {
			(Err(_), Some(previous)) => previous.get_stream(key).await,
			(result, _) => result,
		}
	}

	pub async fn delete_older_than(
		&self,
		prefix: &str,
		cutoff: DateTime<Utc>,
		deletable: impl Fn(&str) -> bool,
	) -> anyhow::Result<usize> {
		let deleted = self
			.current
			.delete_older_than(prefix, cutoff, &deletable)
			.await;
		// Sweep both even when one fails.
		let earlier = match &self.previous {
			Some(previous) => {
				previous
					.delete_older_than(prefix, cutoff, &deletable)
					.await?
			}
			None => 0,
		};
		Ok(deleted? + earlier)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn config() -> S3Config {
		S3Config {
			bucket: "shared".into(),
			..S3Config::from_env()
		}
	}

	#[test]
	fn exports_stay_in_the_shared_bucket_by_default() {
		for private in [None, Some("shared")] {
			let storage = ExportStorage::new(&config(), private);
			assert_eq!(storage.bucket(), "shared");
			assert!(storage.previous.is_none());
		}
	}

	#[test]
	fn exports_go_to_the_private_bucket_when_set() {
		let storage = ExportStorage::new(&config(), Some("private"));
		assert_eq!(storage.bucket(), "private");
		assert_eq!(storage.previous.unwrap().bucket(), "shared");
	}

	/// Against the local MinIO: after `S3_PRIVATE_BUCKET` is set, new
	/// exports never touch the shared bucket and earlier ones still
	/// download and expire. Skipped when MinIO is not running.
	#[tokio::test]
	async fn switching_buckets_keeps_earlier_exports() {
		let id = cuid2::create_id();
		let config = S3Config {
			bucket: format!("test-shared-{id}"),
			..S3Config::from_env()
		};
		let private = format!("test-private-{id}");
		let before = ExportStorage::new(&config, None);
		let s3 = before.current.client().clone();
		let up = tokio::time::timeout(
			std::time::Duration::from_secs(3),
			s3.create_bucket().bucket(&config.bucket).send(),
		)
		.await;
		if !matches!(up, Ok(Ok(_))) {
			eprintln!("skipping: local S3 not reachable");
			return;
		}
		s3.create_bucket().bucket(&private).send().await.unwrap();

		let write = async |storage: &ExportStorage, key: &str| {
			let mut upload = storage.multipart(key.into(), CONTENT_TYPE);
			upload.write(b"email\n").await.unwrap();
			upload.complete().await.unwrap();
		};
		let (old, new) = (file_key("org_1", "exp_old"), file_key("org_1", "exp_new"));
		write(&before, &old).await;
		let after = ExportStorage::new(&config, Some(&private));
		write(&after, &new).await;

		assert!(before.get_stream(&new).await.is_err(), "export leaked");
		assert!(after.get_stream(&new).await.is_ok());
		assert!(after.get_stream(&old).await.is_ok());
		assert!(after.get_stream("exports/org_1/exp_x.csv").await.is_err());

		let future = Utc::now() + chrono::Duration::hours(1);
		let deleted = after
			.delete_older_than(PREFIX, future, is_export_key)
			.await
			.unwrap();
		assert_eq!(deleted, 2);
		for bucket in [&config.bucket, &private] {
			s3.delete_bucket().bucket(bucket).send().await.unwrap();
		}
	}

	#[test]
	fn keys() {
		assert_eq!(file_key("org_1", "exp_a1"), "exports/org_1/exp_a1.csv");
		assert!(is_export_key("exports/org_1/exp_a1.csv"));
		assert!(!is_export_key("exports/org_1/exp_a-1.csv"));
		assert!(!is_export_key("exports/org_1/x/exp_a1.csv"));
		assert!(!is_export_key("exports//exp_a1.csv"));
		assert!(!is_export_key("uploads/org_1/exp_a1.csv"));
		assert!(!is_export_key("exports/org_1/exp_a1.csv.bak"));
	}
}
