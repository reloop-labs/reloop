//! Emails routes, ported from `routes/admin/emails/emails.route.ts` and
//! `emails.controllers.ts`. Attachment parsing is `crate::mime_attachments`.
//!
//! Reading a customer's message (detail with bodies and raw MIME, or an
//! attachment's bytes) writes an `admin_audit_log` row first; a failed write
//! blocks the read.
//!
//! Changes from TS: `q` is escaped for `ILIKE` and bounded to
//! [`crate::extract::MAX_QUERY_LENGTH`] characters (it is matched against unindexed
//! `to_emails::text`); an unknown `status` matches nothing instead of
//! failing the enum cast with a 500; `offset` is capped at 10,000; MIME is
//! parsed off the async runtime; and the download's `Content-Disposition`
//! carries an ASCII `filename` plus an RFC 5987 `filename*` instead of raw
//! UTF-8 bytes.
//!
//! Additions: `since` / `until` on the list (`window.rs`), and the
//! per-organization rollup `GET /v1/emails/by-organization`
//! (`by_organization.rs`), and the shared organization tabs of the
//! console's Emails page (`tabs.rs`).

mod by_organization;
mod db;
mod errors;
mod models;
mod tabs;
mod window;

use axum::{
	Json, Router,
	body::Body,
	extract::{Path, State},
	http::{HeaderValue, header},
	response::{IntoResponse, Response},
	routing::{get, put},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reloop_service::{ApiError, ApiResult, auth::AuthAdmin};
use serde_json::json;
use sqlx::PgPool;
use utoipa::OpenApi;

use self::{
	by_organization::get_emails_by_organization,
	models::{
		ByOrganizationResponse, ByOrganizationSort, ByOrganizationTotals, DomainSent, EmailDetail,
		EmailItem, EmailListFilter, EmailsResponse, ListEmailsQuery, OrganizationEmailRow,
		SortOrder, indexed_attachments, stored_attachments, with_real_sizes,
	},
	tabs::{add_email_tab, list_email_tabs, remove_email_tab},
	window::parse_window,
};
use crate::{
	audit::AdminAuditEntry,
	extract::{QueryParams, check_query_length, default_page, escape_like},
	mime_attachments::{
		ParsedAttachment, StoredAttachmentMeta, find_mime_attachment, parse_mime_attachments,
		safe_download_content_type, sanitize_filename,
	},
	state::AppState,
};

/// This group's operations, merged into the service document in `app.rs`.
#[derive(OpenApi)]
#[openapi(
	paths(
		list_emails,
		by_organization::get_emails_by_organization,
		get_email,
		download_attachment,
		tabs::list_email_tabs,
		tabs::add_email_tab,
		tabs::remove_email_tab
	),
	components(schemas(
		EmailsResponse,
		EmailItem,
		EmailDetail,
		models::EmailEventRow,
		ByOrganizationResponse,
		OrganizationEmailRow,
		ByOrganizationTotals,
		DomainSent,
		ByOrganizationSort,
		SortOrder,
		models::EmailTab,
		models::EmailTabsResponse
	))
)]
pub struct Doc;

/// This group's routes, relative to `/api/admin`; merged in `app.rs`.
pub fn router() -> Router<AppState> {
	Router::new()
		.route("/v1/emails", get(list_emails))
		.route(
			"/v1/emails/by-organization",
			get(get_emails_by_organization),
		)
		.route("/v1/emails/tabs", get(list_email_tabs))
		.route(
			"/v1/emails/tabs/{organizationId}",
			put(add_email_tab).delete(remove_email_tab),
		)
		.route("/v1/emails/{emailId}", get(get_email))
		.route(
			"/v1/emails/{emailId}/attachments/{attachmentId}/download",
			get(download_attachment),
		)
}

/// `packages/db/migrations/0056_admin_email_tab.sql`, applied at startup
/// too so the tabs work before the `migrate` step has run. Idempotent.
const EMAIL_TAB_MIGRATION: &str =
	include_str!("../../../../../../packages/db/migrations/0056_admin_email_tab.sql");

pub async fn ensure_schema(db: &PgPool) -> sqlx::Result<()> {
	for statement in EMAIL_TAB_MIGRATION.split("--> statement-breakpoint") {
		let statement = statement.trim();
		if !statement.is_empty() {
			sqlx::raw_sql(statement).execute(db).await?;
		}
	}
	Ok(())
}

/// Longest `since`..`until` window of the list, in days.
const LIST_MAX_WINDOW_DAYS: i64 = 90;

/// Most organizations `excludeOrganizationId` may list.
const LIST_MAX_EXCLUDED_ORGS: usize = 20;

/// Validates the list query into filters.
fn list_filter(
	query: &ListEmailsQuery,
	now: chrono::NaiveDateTime,
) -> Result<Option<EmailListFilter>, ApiError> {
	let window = parse_window(
		query.since.as_deref(),
		query.until.as_deref(),
		false,
		LIST_MAX_WINDOW_DAYS,
		now,
	)?;
	let non_empty = |v: &Option<String>| v.clone().filter(|v| !v.is_empty());
	let pattern = match non_empty(&query.q) {
		Some(q) => {
			check_query_length(&q)?;
			Some(format!("%{}%", escape_like(&q)))
		}
		None => None,
	};
	let mut exclude_organization_ids: Vec<String> = query
		.exclude_organization_id
		.as_deref()
		.unwrap_or_default()
		.split(',')
		.map(str::trim)
		.filter(|id| !id.is_empty())
		.map(str::to_string)
		.collect();
	exclude_organization_ids.sort_unstable();
	exclude_organization_ids.dedup();
	if exclude_organization_ids.len() > LIST_MAX_EXCLUDED_ORGS {
		return Err(errors::too_many_excluded_organizations(
			LIST_MAX_EXCLUDED_ORGS,
		));
	}
	let status = non_empty(&query.status);
	if let Some(status) = &status
		&& !db::EMAIL_STATUSES.contains(&status.as_str())
	{
		// No row can have it (TS failed the enum cast with a 500).
		return Ok(None);
	}
	Ok(Some(EmailListFilter {
		organization_id: non_empty(&query.organization_id),
		exclude_organization_ids,
		user_id: non_empty(&query.user_id),
		status,
		pattern,
		since: window.since,
		until: window.until,
	}))
}

/// List email logs across organizations
///
/// Platform admin only. Newest first; filter by organization, user, status,
/// a case-insensitive match on sender, subject and recipients, or a
/// creation window: `since` (ISO 8601, at most 90 days ago) and `until`
/// (exclusive, after `since`, at most 90 days after it).
/// `excludeOrganizationId` (comma-separated, at most 20) leaves those
/// organizations out. `count=false` skips counting the matches and returns
/// `total` as null.
#[utoipa::path(
	get,
	path = "/v1/emails",
	tag = "Admin",
	operation_id = "getApiAdminV1Emails",
	params(ListEmailsQuery),
	responses(
		(status = 200, body = EmailsResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn list_emails(
	AuthAdmin(_ctx): AuthAdmin,
	State(db): State<PgPool>,
	QueryParams(query): QueryParams<ListEmailsQuery>,
) -> ApiResult<Json<EmailsResponse>> {
	let page = default_page(query.limit, query.offset)?;
	let Some(filter) = list_filter(&query, chrono::Utc::now().naive_utc())? else {
		return Ok(Json(EmailsResponse {
			items: Vec::new(),
			total: query.count.unwrap_or(true).then_some(0),
		}));
	};
	// The count reads every matching row; skip it when the caller asked to.
	let count = async {
		if query.count.unwrap_or(true) {
			db::count_emails(&db, &filter).await.map(Some)
		} else {
			Ok(None)
		}
	};
	let (total, rows) = tokio::try_join!(
		count,
		db::list_emails(&db, &filter, page.limit, page.offset),
	)
	.map_err(ApiError::internal)?;
	let items = rows
		.into_iter()
		.map(|row| EmailItem {
			id: row.id,
			organization_id: row.organization_id,
			organization_name: row.organization_name,
			from_email: row.from_email,
			to_emails: row.to_emails,
			subject: row.subject,
			status: row.status,
			created_at: row.created_at,
			sent_at: row.sent_at,
			attachments: stored_attachments(row.attachments),
		})
		.collect();
	Ok(Json(EmailsResponse { items, total }))
}

/// Parses MIME on the blocking pool: a raw message can be megabytes.
async fn parse_off_runtime(raw: String) -> Vec<ParsedAttachment> {
	tokio::task::spawn_blocking(move || parse_mime_attachments(&raw))
		.await
		.unwrap_or_default()
}

/// `getEmailController`: the detail, audited before it is returned.
pub async fn email_detail(
	db: &PgPool,
	email_id: &str,
	actor_user_id: &str,
) -> ApiResult<EmailDetail> {
	let Some(email) = db::find_email(db, email_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::email_not_found(email_id));
	};
	let events = db::list_events(db, email_id)
		.await
		.map_err(ApiError::internal)?;

	// Reading a customer's message (body, raw MIME) is audited, and the audit
	// write must succeed before the content leaves the service.
	AdminAuditEntry::new(actor_user_id, "email.content_viewed", "email_log")
		.resource(&email.id)
		.organization(&email.organization_id)
		.write(db)
		.await
		.map_err(ApiError::internal)?;

	let attachments = indexed_attachments(email.attachments);
	let attachments = match (&email.raw_message, attachments.is_empty()) {
		(Some(raw), false) => {
			let parsed = parse_off_runtime(raw.clone()).await;
			with_real_sizes(attachments, &parsed)
		}
		_ => attachments.into_iter().map(|(_, a)| a).collect(),
	};

	Ok(EmailDetail {
		id: email.id,
		message_id: email.message_id,
		organization_id: email.organization_id,
		organization_name: email.organization_name,
		domain_id: email.domain_id,
		domain_name: email.domain_name,
		user_id: email.user_id,
		apikey_id: email.apikey_id,
		from_email: email.from_email,
		from_name: email.from_name,
		to_emails: email.to_emails,
		cc_emails: email.cc_emails,
		bcc_emails: email.bcc_emails,
		reply_to: email.reply_to,
		subject: email.subject,
		text_body: email.text_body,
		html_body: email.html_body,
		raw_message: email.raw_message,
		status: email.status,
		priority: email.priority,
		error_message: email.error_message,
		provider: email.provider,
		provider_message_id: email.provider_message_id,
		size: email.size,
		headers: email.headers,
		sent_at: email.sent_at,
		delivered_at: email.delivered_at,
		failed_at: email.failed_at,
		created_at: email.created_at,
		updated_at: email.updated_at,
		attachments,
		events,
	})
}

/// Get single email detail with events
///
/// Platform admin only. Returns the message with bodies, raw MIME, events
/// (oldest first) and attachment sizes read from the raw MIME. Each read is
/// recorded in the admin audit log before the content is returned.
#[utoipa::path(
	get,
	path = "/v1/emails/{emailId}",
	tag = "Admin",
	operation_id = "getApiAdminV1EmailsByEmailId",
	params(("emailId" = String, Path)),
	responses(
		(status = 200, body = EmailDetail),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn get_email(
	AuthAdmin(ctx): AuthAdmin,
	State(db): State<PgPool>,
	Path(email_id): Path<String>,
) -> ApiResult<Json<EmailDetail>> {
	email_detail(&db, &email_id, &ctx.user_id).await.map(Json)
}

/// Characters escaped in an RFC 5987 `filename*` value (attr-char kept).
const FILENAME_STAR: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'!')
	.remove(b'#')
	.remove(b'$')
	.remove(b'&')
	.remove(b'+')
	.remove(b'-')
	.remove(b'.')
	.remove(b'^')
	.remove(b'_')
	.remove(b'`')
	.remove(b'|')
	.remove(b'~');

/// `attachment; filename="<name>"` for an already sanitized name. A
/// non-ASCII name gets an ASCII fallback plus `filename*=UTF-8''...`.
pub fn content_disposition(filename: &str) -> String {
	let printable = |c: char| c.is_ascii() && !c.is_ascii_control();
	if filename.chars().all(printable) {
		return format!("attachment; filename=\"{filename}\"");
	}
	let fallback: String = filename
		.chars()
		.map(|c| if printable(c) { c } else { '_' })
		.collect();
	format!(
		"attachment; filename=\"{fallback}\"; filename*=UTF-8''{}",
		utf8_percent_encode(filename, FILENAME_STAR)
	)
}

/// Download an email attachment
///
/// Reconstruct a single attachment's bytes from the stored raw MIME and return them as a file download.
#[utoipa::path(
	get,
	path = "/v1/emails/{emailId}/attachments/{attachmentId}/download",
	tag = "Admin",
	operation_id = "getApiAdminV1EmailsByEmailIdAttachmentsByAttachmentIdDownload",
	params(("emailId" = String, Path), ("attachmentId" = String, Path)),
	responses(
		(status = 200, description = "The file bytes", content_type = "application/octet-stream"),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	)
)]
pub async fn download_attachment(
	AuthAdmin(ctx): AuthAdmin,
	State(db): State<PgPool>,
	Path((email_id, attachment_id)): Path<(String, String)>,
) -> ApiResult<Response> {
	let Some(email) = db::find_email_raw(&db, &email_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::email_not_found(&email_id));
	};
	// The position in the stored array, malformed entries included.
	let Some((index, meta)) = indexed_attachments(email.attachments)
		.into_iter()
		.find(|(_, a)| a.id == attachment_id)
	else {
		return Err(errors::attachment_not_found(&email_id, &attachment_id));
	};
	let Some(raw) = email.raw_message else {
		return Err(errors::raw_message_missing(&email_id));
	};
	let stored_name = meta.filename.clone();
	let content_id = meta.content_id.clone().flatten();
	let found = tokio::task::spawn_blocking(move || {
		find_mime_attachment(
			&raw,
			StoredAttachmentMeta {
				filename: &stored_name,
				content_id: content_id.as_deref(),
			},
			index,
		)
	})
	.await
	.map_err(ApiError::internal)?;
	let Some(found) = found.filter(|f| !f.bytes.is_empty()) else {
		return Err(errors::attachment_not_in_mime(&email_id, &meta.filename));
	};
	let filename = sanitize_filename(if found.filename.is_empty() {
		&meta.filename
	} else {
		&found.filename
	});

	// Audited before the bytes are returned; a failed write blocks the download.
	AdminAuditEntry::new(&ctx.user_id, "email.attachment_downloaded", "email_log")
		.resource(&email.id)
		.organization(&email.organization_id)
		.metadata(json!({ "attachmentId": attachment_id, "filename": filename }))
		.write(&db)
		.await
		.map_err(ApiError::internal)?;

	// The type comes from the sender's MIME; never let it pick something the
	// browser would render (HTML, SVG) on the admin origin.
	let content_type = safe_download_content_type(Some(if found.content_type.is_empty() {
		&meta.content_type
	} else {
		&found.content_type
	}));
	let disposition =
		HeaderValue::from_str(&content_disposition(&filename)).map_err(ApiError::internal)?;
	Ok((
		[
			(header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
			(header::CONTENT_DISPOSITION, disposition),
			// Customer content: never keep a copy in a browser or proxy cache.
			(header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
			(
				header::X_CONTENT_TYPE_OPTIONS,
				HeaderValue::from_static("nosniff"),
			),
		],
		Body::from(found.bytes),
	)
		.into_response())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn dispositions_are_header_safe() {
		assert_eq!(
			content_disposition("report.pdf"),
			"attachment; filename=\"report.pdf\""
		);
		let encoded = content_disposition("résumé 1.pdf");
		assert_eq!(
			encoded,
			"attachment; filename=\"r_sum_ 1.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9%201.pdf"
		);
		assert!(HeaderValue::from_str(&encoded).is_ok());
	}

	#[test]
	fn list_filters() {
		let query = ListEmailsQuery {
			q: Some("50%_off".into()),
			status: Some("bounced".into()),
			organization_id: Some(String::new()),
			..Default::default()
		};
		let filter = list_filter(&query, now()).unwrap().unwrap();
		assert_eq!(filter.pattern.as_deref(), Some("%50\\%\\_off%"));
		assert_eq!(filter.status.as_deref(), Some("bounced"));
		assert_eq!(filter.organization_id, None);

		let unknown = ListEmailsQuery {
			status: Some("nope".into()),
			..Default::default()
		};
		assert_eq!(list_filter(&unknown, now()).unwrap(), None);

		let excluded = ListEmailsQuery {
			exclude_organization_id: Some(" org_b,org_a,,org_b ".into()),
			..Default::default()
		};
		let filter = list_filter(&excluded, now()).unwrap().unwrap();
		assert_eq!(filter.exclude_organization_ids, ["org_a", "org_b"]);

		let too_many = ListEmailsQuery {
			exclude_organization_id: Some(
				(0..=LIST_MAX_EXCLUDED_ORGS)
					.map(|i| format!("org_{i}"))
					.collect::<Vec<_>>()
					.join(","),
			),
			..Default::default()
		};
		assert_eq!(list_filter(&too_many, now()).unwrap_err().status, 400);

		let long = ListEmailsQuery {
			q: Some("x".repeat(crate::extract::MAX_QUERY_LENGTH + 1)),
			..Default::default()
		};
		assert_eq!(list_filter(&long, now()).unwrap_err().status, 422);

		let windowed = ListEmailsQuery {
			since: Some("2026-12-01T00:00:00.000Z".into()),
			until: Some("2026-12-02T00:00:00.000Z".into()),
			..Default::default()
		};
		let filter = list_filter(&windowed, now()).unwrap().unwrap();
		assert_eq!(filter.since.unwrap().to_string(), "2026-12-01 00:00:00");
		assert_eq!(filter.until.unwrap().to_string(), "2026-12-02 00:00:00");
		for (since, until) in [
			("nope", ""),
			("2026-08-01T00:00:00Z", ""),
			("2026-12-02T00:00:00Z", "2026-12-01T00:00:00Z"),
		] {
			let bad = ListEmailsQuery {
				since: Some(since.into()),
				until: Some(until.into()),
				..Default::default()
			};
			assert_eq!(list_filter(&bad, now()).unwrap_err().status, 422);
		}
	}

	fn now() -> chrono::NaiveDateTime {
		chrono::NaiveDate::from_ymd_opt(2026, 12, 16)
			.unwrap()
			.and_hms_opt(12, 0, 0)
			.unwrap()
	}

	/// `admin-db.test.ts`: "email detail writes an audit row, and fails
	/// closed". Opt-in: `ADMIN_DB_TESTS=1 cargo test -p be-admin`.
	#[tokio::test]
	async fn email_detail_is_audited_and_fails_closed() {
		crate::test_db::with_db(|fx| async move {
			let db = &fx.state.db;
			let owner = fx.new_user("mail_owner", "user").await;
			let admin = fx.new_user("mail_admin", "super-admin").await;
			let org = fx.new_org("mail").await;
			let tag = &fx.tag;
			let domain_id = format!("dom_{tag}");
			let email_id = format!("el_{tag}");
			// The organization's cascade removes the domain and the email.
			sqlx::query(
				"INSERT INTO domain (id, domain, organization_id, user_id) VALUES ($1, $2, $3, $4)",
			)
			.bind(&domain_id)
			.bind(format!("{tag}.example.test"))
			.bind(&org)
			.bind(&owner)
			.execute(db)
			.await
			.unwrap();
			sqlx::query(
				"INSERT INTO email_log (id, message_id, organization_id, domain_id, from_email, to_emails, subject) \
				 VALUES ($1, $2, $3, $4, $5, '[\"someone@example.test\"]'::jsonb, 'private')",
			)
			.bind(&email_id)
			.bind(format!("<{tag}@example.test>"))
			.bind(&org)
			.bind(&domain_id)
			.bind(format!("hi@{tag}.example.test"))
			.execute(db)
			.await
			.unwrap();

			let detail = email_detail(db, &email_id, &admin).await.unwrap();
			assert_eq!(detail.id, email_id);
			let audit: Vec<(String, Option<String>)> = sqlx::query_as(
				"SELECT action, organization_id FROM admin_audit_log WHERE resource_id = $1",
			)
			.bind(&email_id)
			.fetch_all(db)
			.await
			.unwrap();
			assert_eq!(audit, vec![("email.content_viewed".to_string(), Some(org))]);
			// An actor with no user row fails the audit insert: no content.
			assert!(
				email_detail(db, &email_id, &fx.ghost().0.user_id)
					.await
					.is_err()
			);
		})
		.await;
	}
}
