//! `contact.export_ready`, published by `contacts` when an export file is
//! ready: the download link, to the member who asked for it.

use super::{Ctx, address};
use crate::{
	db,
	dedup::{claim_once, release},
	errors::{Outcome, Skip, skip},
	format::{count, thousands},
	links,
	models::{ContactExportReady, present},
	render::{Template, contexts::ExportReadyContext},
	subjects::{CONTACT_EXPORT_READY, queues},
	worker::Route,
};

/// One mail per export, ever (the link lives for days).
const DEDUP_TTL: u64 = 7 * 24 * 60 * 60;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::with_default_timeout(
		CONTACT_EXPORT_READY,
		queues::EXPORT,
		ctx.clone(),
		export_ready,
	)]
}

pub fn subject(total_rows: i64) -> String {
	format!(
		"Your contacts export is ready ({} rows)",
		thousands(total_rows)
	)
}

async fn export_ready(ctx: Ctx, payload: ContactExportReady) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.to) else {
		return skip(Skip::InvalidPayload("to"));
	};
	let (Some(export_id), Some(organization_id)) = (
		present(&payload.export_id),
		present(&payload.organization_id),
	) else {
		return skip(Skip::InvalidPayload("exportId / organizationId"));
	};
	let Some(download_url) = present(&payload.download_url) else {
		return skip(Skip::InvalidPayload("downloadUrl"));
	};
	// The file holds the organization's contacts: the link only goes to
	// one of its members, and only points at our own site.
	if !links::is_trusted(download_url, &ctx.config.base_url) {
		return skip(Skip::UntrustedLink);
	}
	if db::member_by_email(&ctx.db, organization_id, to)
		.await?
		.is_none()
	{
		return skip(Skip::NotFound("recipient in this organization"));
	}
	let key = format!(
		"email:export-ready:{}",
		payload.export_id.as_deref().unwrap_or(export_id)
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let total_rows = count(payload.total_rows.unwrap_or_default());
	let context = ExportReadyContext {
		total_rows,
		file_name: payload.file_name.clone().unwrap_or_default(),
		download_url: download_url.to_string(),
		expires_at: present(&payload.expires_at).map(str::to_string),
		dashboard_url: ctx.url("/dashboard/contacts"),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::ExportReady,
			&context,
			"exports",
			&ctx.app_name,
			to,
			subject(total_rows),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn subject_uses_thousands_separators() {
		assert_eq!(
			subject(12345),
			"Your contacts export is ready (12,345 rows)"
		);
		assert_eq!(subject(7), "Your contacts export is ready (7 rows)");
	}
}
