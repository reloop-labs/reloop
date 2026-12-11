//! Where emailed export files live in S3 (`lib/export-storage.ts`). The
//! I/O (streamed multipart upload, streamed download, sweep) is
//! `reloop_service::s3::S3Storage`; this module owns the keys. Objects live
//! under the private `exports/` prefix (see `upload`'s `PUBLIC_PREFIXES`).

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

#[cfg(test)]
mod tests {
	use super::*;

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
