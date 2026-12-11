//! The emailed export (`processExportEmail`): pages of rows go straight into
//! a multipart upload, then a signed link is announced with
//! `contact.export_ready`, which the email service turns into the mail.
//!
//! Runs in a background task after the 202. A restart mid-job leaves its
//! record `queued`/`processing` with no lock behind it; the status endpoint
//! reports such a job as `failed` (see [`super::record::lock_held`]).

use chrono::{SecondsFormat, Utc};
use serde::Serialize;

use super::{
	query::{ExportFilter, Pager},
	record::{self, JobStatus, LockGuard},
	storage, token,
};
use crate::state::AppState;

pub const CONTACT_EXPORT_READY: &str = "contact.export_ready";

/// `ContactExportReadyPayload`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReady<'a> {
	pub organization_id: &'a str,
	pub to: &'a str,
	pub export_id: &'a str,
	pub download_url: String,
	pub total_rows: i64,
	pub file_name: String,
	pub expires_at: String,
}

pub struct Job {
	pub export_id: String,
	pub organization_id: String,
	pub recipient: String,
	pub filter: ExportFilter,
	pub total: i64,
}

fn now_iso() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `contacts_<YYYY-MM-DD>.csv` (UTC), like the TS.
pub fn file_name() -> String {
	format!("contacts_{}.csv", Utc::now().format("%Y-%m-%d"))
}

/// The download link in the email. The unversioned path, as the TS sends.
pub fn download_url(base_url: &str, token: &str) -> String {
	format!("{base_url}/api/contacts/export/download?token={token}")
}

/// Starts the job in the background. `lock` is the organization's email
/// export lock; it is released when the job ends, however it ends.
pub fn spawn(state: AppState, job: Job, lock: LockGuard) {
	tokio::spawn(async move {
		let cache = record::cache(&state.redis);
		let export_id = job.export_id.clone();
		let organization_id = job.organization_id.clone();
		// An inner task so a panic is caught and the record still ends.
		let outcome = tokio::spawn(run(state, job)).await;
		let failed = match outcome {
			Ok(Ok(())) => false,
			Ok(Err(error)) => {
				tracing::error!(export_id, organization_id, error = %format!("{error:#}"), "Contact export email job failed");
				true
			}
			Err(error) => {
				tracing::error!(export_id, organization_id, error = %error, "Contact export email job panicked");
				true
			}
		};
		if failed {
			record::update(&cache, &export_id, JobStatus::Failed, None, Some(now_iso())).await;
		}
		lock.release().await;
	});
}

async fn run(state: AppState, job: Job) -> anyhow::Result<()> {
	let cache = record::cache(&state.redis);
	record::update(&cache, &job.export_id, JobStatus::Processing, None, None).await;

	let mut upload = state.storage.multipart(
		storage::file_key(&job.organization_id, &job.export_id),
		storage::CONTENT_TYPE,
	);
	let written = async {
		upload.write(super::csv::HEADER.as_bytes()).await?;
		let mut pager = Pager::new(
			state.db.clone(),
			job.organization_id.clone(),
			job.filter.clone(),
			job.total,
		);
		while let Some(chunk) = pager.next_chunk().await? {
			upload.write(chunk.as_bytes()).await?;
		}
		anyhow::Ok(pager.exported())
	}
	.await;
	let exported = match written {
		Ok(exported) => exported,
		Err(error) => {
			upload.abort().await;
			return Err(error);
		}
	};
	upload.complete().await?;

	let expires_at_ms = Utc::now().timestamp_millis() + token::LINK_TTL_MS;
	let token = token::sign(
		&job.export_id,
		&job.organization_id,
		expires_at_ms,
		&state.config.export_download_secret,
	);
	let expires_at = chrono::DateTime::from_timestamp_millis(expires_at_ms)
		.unwrap_or_default()
		.to_rfc3339_opts(SecondsFormat::Millis, true);
	state
		.bus
		.publish(
			CONTACT_EXPORT_READY,
			&ExportReady {
				organization_id: &job.organization_id,
				to: &job.recipient,
				export_id: &job.export_id,
				download_url: download_url(&state.config.base_url, &token),
				total_rows: exported,
				file_name: file_name(),
				expires_at,
			},
		)
		.await?;

	record::update(
		&cache,
		&job.export_id,
		JobStatus::Ready,
		Some(exported),
		Some(now_iso()),
	)
	.await;
	tracing::info!(
		export_id = job.export_id,
		organization_id = job.organization_id,
		total_rows = exported,
		"Contact export emailed"
	);
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn payload_matches_the_typescript() {
		let payload = ExportReady {
			organization_id: "org_1",
			to: "a@b.c",
			export_id: "exp_1",
			download_url: download_url("https://local.reloop.sh", "t.s"),
			total_rows: 2,
			file_name: "contacts_2026-01-01.csv".into(),
			expires_at: "2026-01-08T00:00:00.000Z".into(),
		};
		assert_eq!(
			serde_json::to_string(&payload).unwrap(),
			r#"{"organizationId":"org_1","to":"a@b.c","exportId":"exp_1","downloadUrl":"https://local.reloop.sh/api/contacts/export/download?token=t.s","totalRows":2,"fileName":"contacts_2026-01-01.csv","expiresAt":"2026-01-08T00:00:00.000Z"}"#
		);
	}
}
