//! Every SQL query the HTTP surface runs (the send engine keeps its own in
//! `engine/`). Timestamps are written as UTC with millisecond precision,
//! matching what the Bun service (a JS `Date`) wrote.
//!
//! Every statement names the organization in its `WHERE`, and every status
//! change re-checks the status it expects, so a request racing the send
//! engine (or another request) changes nothing instead of the wrong thing.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDateTime, Utc};
use reloop_service::pagination::CursorPosition;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, QueryBuilder};

use crate::{
	models::{CampaignRow, ClickedLink, RecipientCounts, RecipientListRow},
	scope::CampaignScope,
};

/// The `campaign` columns read into [`CampaignRow`], enums as text.
pub const CAMPAIGN_COLUMNS: &str = "id, organization_id, user_id, name, subject, preview_text, \
	from_name, from_email, reply_to, status::text AS status, audience_type::text AS audience_type, \
	audience_target_id, audience_target_name, csv_emails, template_id, content, content_html, \
	scheduled_at, started_at, sent_at, cancelled_at, recipient_count, sent_count, delivered_count, \
	opened_count, clicked_count, failed_count, skipped_count, last_error, deleted_at, created_at, \
	updated_at";

/// Statuses in which a campaign can still be edited, sent or (re)scheduled.
pub const EDITABLE_STATUSES: &str = "('draft', 'scheduled')";

pub fn now_millis() -> NaiveDateTime {
	to_millis(Utc::now())
}

pub fn to_millis(at: DateTime<Utc>) -> NaiveDateTime {
	DateTime::from_timestamp_millis(at.timestamp_millis())
		.unwrap_or(at)
		.naive_utc()
}

/// `text` with LIKE's wildcards escaped, so `%`, `_` and `\` match literally.
pub fn escape_like(text: &str) -> String {
	text.replace('\\', r"\\")
		.replace('%', r"\%")
		.replace('_', r"\_")
}

/// A live campaign of the organization (`requireCampaign` without scope).
pub async fn find_campaign(
	db: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<CampaignRow>> {
	sqlx::query_as(&format!(
		"SELECT {CAMPAIGN_COLUMNS} FROM campaign \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The template's name, only when it belongs to the organization.
pub async fn template_name(
	db: &PgPool,
	template_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar("SELECT name FROM template WHERE id = $1 AND organization_id = $2 LIMIT 1")
		.bind(template_id)
		.bind(organization_id)
		.fetch_optional(db)
		.await
}

/// The organization's live sending domain named `domain`.
#[derive(Debug, sqlx::FromRow)]
pub struct SendingDomain {
	pub status: String,
	pub blocked: bool,
	pub blocked_message: Option<String>,
}

pub async fn sending_domain(
	db: &PgPool,
	organization_id: &str,
	domain: &str,
) -> sqlx::Result<Option<SendingDomain>> {
	sqlx::query_as(
		"SELECT status::text AS status, sending_blocked_at IS NOT NULL AS blocked, \
		 sending_blocked_message AS blocked_message FROM domain \
		 WHERE organization_id = $1 AND domain = $2 AND deleted_at IS NULL \
		 ORDER BY created_at DESC LIMIT 1",
	)
	.bind(organization_id)
	.bind(domain)
	.fetch_optional(db)
	.await
}

/// Values for a new campaign.
pub struct NewCampaign<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub name: &'a str,
	pub subject: &'a str,
	pub preview_text: Option<&'a str>,
	pub from_name: &'a str,
	pub from_email: &'a str,
	pub reply_to: Option<&'a str>,
	pub status: &'a str,
	pub audience_type: &'a str,
	pub audience_target_id: Option<&'a str>,
	pub audience_target_name: Option<&'a str>,
	pub csv_emails: Value,
	pub template_id: Option<&'a str>,
	pub content: Value,
	pub content_html: &'a str,
	pub scheduled_at: Option<NaiveDateTime>,
}

pub fn new_campaign_id() -> String {
	format!("cmp_{}", cuid2::create_id())
}

pub async fn insert_campaign(
	db: impl PgExecutor<'_>,
	new: NewCampaign<'_>,
) -> sqlx::Result<CampaignRow> {
	sqlx::query_as(&format!(
		"INSERT INTO campaign (id, organization_id, user_id, name, subject, preview_text, \
		 from_name, from_email, reply_to, status, audience_type, audience_target_id, \
		 audience_target_name, csv_emails, template_id, content, content_html, scheduled_at, \
		 created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::campaign_status, \
		 $11::campaign_audience_type, $12, $13, $14, $15, $16, $17, $18, $19, $19) \
		 RETURNING {CAMPAIGN_COLUMNS}"
	))
	.bind(new_campaign_id())
	.bind(new.organization_id)
	.bind(new.user_id)
	.bind(new.name)
	.bind(new.subject)
	.bind(new.preview_text)
	.bind(new.from_name)
	.bind(new.from_email)
	.bind(new.reply_to)
	.bind(new.status)
	.bind(new.audience_type)
	.bind(new.audience_target_id)
	.bind(new.audience_target_name)
	.bind(new.csv_emails)
	.bind(new.template_id)
	.bind(new.content)
	.bind(new.content_html)
	.bind(new.scheduled_at)
	.bind(now_millis())
	.fetch_one(db)
	.await
}

/// The columns a `PATCH` changes; `None` leaves a column alone. For nullable
/// columns the inner `None` writes `NULL`.
#[derive(Debug, Default)]
pub struct CampaignPatch {
	pub name: Option<String>,
	pub subject: Option<String>,
	pub preview_text: Option<Option<String>>,
	pub from_name: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<Option<String>>,
	pub audience_type: Option<&'static str>,
	pub audience_target_id: Option<Option<String>>,
	pub audience_target_name: Option<Option<String>>,
	pub template_id: Option<Option<String>>,
	pub content: Option<Value>,
	pub content_html: Option<String>,
	pub csv_emails: Option<Value>,
}

/// Applies `patch` while the campaign is still draft or scheduled. `None`
/// when it is gone or started sending meanwhile.
pub async fn update_campaign(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	patch: CampaignPatch,
) -> sqlx::Result<Option<CampaignRow>> {
	let mut q: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE campaign SET updated_at = ");
	q.push_bind(now_millis());
	macro_rules! set {
		($column:literal, $value:expr) => {
			if let Some(value) = $value {
				q.push(concat!(", ", $column, " = "));
				q.push_bind(value);
			}
		};
	}
	set!("name", patch.name);
	set!("subject", patch.subject);
	set!("preview_text", patch.preview_text);
	set!("from_name", patch.from_name);
	set!("from_email", patch.from_email);
	set!("reply_to", patch.reply_to);
	if let Some(audience_type) = patch.audience_type {
		q.push(", audience_type = ");
		q.push_bind(audience_type);
		q.push("::campaign_audience_type");
	}
	set!("audience_target_id", patch.audience_target_id);
	set!("audience_target_name", patch.audience_target_name);
	set!("template_id", patch.template_id);
	set!("content", patch.content);
	set!("content_html", patch.content_html);
	set!("csv_emails", patch.csv_emails);
	q.push(" WHERE id = ");
	q.push_bind(id);
	q.push(" AND organization_id = ");
	q.push_bind(organization_id);
	q.push(format_args!(
		" AND deleted_at IS NULL AND status IN {EDITABLE_STATUSES} RETURNING {CAMPAIGN_COLUMNS}"
	));
	q.build_query_as().fetch_optional(db).await
}

/// draft | scheduled → sending (the "send now" claim). `None` when the
/// campaign was no longer draft or scheduled.
pub async fn claim_launch(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(&format!(
		"UPDATE campaign SET status = 'sending', updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 AND status IN {EDITABLE_STATUSES} RETURNING id"
	))
	.bind(id)
	.bind(organization_id)
	.bind(now_millis())
	.fetch_optional(db)
	.await
}

/// Undoes [`claim_launch`] when the start could not be queued, unless the
/// engine already started it (or it was cancelled meanwhile).
pub async fn revert_launch(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	previous_status: &str,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE campaign SET status = $3::campaign_status, updated_at = $4 \
		 WHERE id = $1 AND organization_id = $2 AND status = 'sending' AND started_at IS NULL",
	)
	.bind(id)
	.bind(organization_id)
	.bind(previous_status)
	.bind(now_millis())
	.execute(db)
	.await?;
	Ok(())
}

/// draft | scheduled → scheduled at `at`.
pub async fn set_scheduled(
	db: &PgPool,
	id: &str,
	organization_id: &str,
	at: NaiveDateTime,
) -> sqlx::Result<Option<CampaignRow>> {
	sqlx::query_as(&format!(
		"UPDATE campaign SET status = 'scheduled', scheduled_at = $3, updated_at = $4 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 AND status IN {EDITABLE_STATUSES} RETURNING {CAMPAIGN_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(at)
	.bind(now_millis())
	.fetch_optional(db)
	.await
}

/// scheduled → draft, clearing the time.
pub async fn unschedule(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<CampaignRow>> {
	sqlx::query_as(&format!(
		"UPDATE campaign SET status = 'draft', scheduled_at = NULL, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL AND status = 'scheduled' \
		 RETURNING {CAMPAIGN_COLUMNS}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(now_millis())
	.fetch_optional(db)
	.await
}

/// Soft delete, only while draft or cancelled.
pub async fn soft_delete(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"UPDATE campaign SET deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 AND status IN ('draft', 'cancelled') RETURNING id",
	)
	.bind(id)
	.bind(organization_id)
	.bind(now_millis())
	.fetch_optional(db)
	.await
}

/// Soft-deletes a campaign that `create` made but could not schedule, so a
/// failed request leaves nothing the engine would send.
pub async fn discard_unsent(db: &PgPool, id: &str, organization_id: &str) -> sqlx::Result<()> {
	sqlx::query(&format!(
		"UPDATE campaign SET deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL \
		 AND status IN {EDITABLE_STATUSES}"
	))
	.bind(id)
	.bind(organization_id)
	.bind(now_millis())
	.execute(db)
	.await?;
	Ok(())
}

/// Filters of `GET /v1/list`.
pub struct ListFilter<'a> {
	pub organization_id: &'a str,
	pub scope: &'a CampaignScope,
	pub statuses: &'a [String],
	/// Trimmed, non-empty.
	pub search: Option<&'a str>,
}

fn push_list_filter<'a>(q: &mut QueryBuilder<'a, Postgres>, filter: &'a ListFilter<'a>) {
	q.push(" WHERE organization_id = ");
	q.push_bind(filter.organization_id);
	q.push(" AND deleted_at IS NULL");
	filter.scope.push_address_filter(q, "from_email");
	if !filter.statuses.is_empty() {
		q.push(" AND status::text = ANY(");
		q.push_bind(filter.statuses);
		q.push("::text[])");
	}
	if let Some(search) = filter.search {
		let pattern = format!("%{}%", escape_like(search));
		q.push(" AND (");
		let mut any = q.separated(" OR ");
		for column in ["name", "subject", "audience_target_name"] {
			any.push(format!("{column} ILIKE "));
			any.push_bind_unseparated(pattern.clone());
			any.push_unseparated(r" ESCAPE '\'");
		}
		q.push(")");
	}
}

pub async fn count_campaigns(db: &PgPool, filter: &ListFilter<'_>) -> sqlx::Result<i64> {
	let mut q = QueryBuilder::new("SELECT count(*) FROM campaign");
	push_list_filter(&mut q, filter);
	q.build_query_scalar().fetch_one(db).await
}

/// Newest first by `(created_at, id)`; `limit` should be one more than the
/// page size, to tell whether another page follows.
pub async fn list_campaigns(
	db: &PgPool,
	filter: &ListFilter<'_>,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<CampaignRow>> {
	let mut q = QueryBuilder::new(format!("SELECT {CAMPAIGN_COLUMNS} FROM campaign"));
	push_list_filter(&mut q, filter);
	push_after(&mut q, after, "created_at", "id");
	q.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ");
	q.push_bind(limit);
	q.push(" OFFSET ");
	q.push_bind(offset);
	q.build_query_as().fetch_all(db).await
}

/// ` AND (<created_at>, <id>) < cursor`, at the cursor's millisecond
/// precision.
fn push_after(
	q: &mut QueryBuilder<'_, Postgres>,
	after: Option<&CursorPosition>,
	created_at: &str,
	id: &str,
) {
	if let Some(after) = after {
		q.push(format_args!(
			" AND (date_trunc('milliseconds', {created_at}), {id}) < ("
		));
		q.push_bind(after.created_at);
		q.push("::timestamp, ");
		q.push_bind(after.id.clone());
		q.push(")");
	}
}

// ---- Recipients -----------------------------------------------------------

/// Recipients joined with their live contact (same organization, same
/// address) and their email log.
const RECIPIENT_JOINS: &str = " FROM campaign_recipient cr \
	LEFT JOIN contact c ON c.organization_id = cr.organization_id AND c.email = cr.email \
	AND c.deleted_at IS NULL \
	LEFT JOIN email_log el ON el.id = cr.email_log_id AND el.organization_id = cr.organization_id";

/// One pass over a recipient's events (one index lookup) instead of one
/// `EXISTS` per category. Over zero events the flags are `NULL`, which the
/// conditions treat as false, exactly like a failed `EXISTS`.
const EVENTS_JOIN: &str = " LEFT JOIN LATERAL (SELECT \
	bool_or(ee.type = 'unsubscribed') AS unsubscribed, \
	bool_or(ee.type = 'bounced') AS bounced, \
	bool_or(ee.type = 'complaint') AS complaint, \
	(count(*) FILTER (WHERE ee.type = 'clicked'))::int AS clicks, \
	(count(DISTINCT ee.metadata->>'url') FILTER (WHERE ee.type = 'clicked' \
	AND coalesce(ee.metadata->>'url', '') <> ''))::int AS unique_clicks \
	FROM email_event ee WHERE ee.email_log_id = cr.email_log_id) ev ON true";

/// Per-row click counts without the lateral join, for pages that need no
/// event filter: Postgres evaluates these after `LIMIT`.
const CLICK_COUNT_SUBQUERY: &str = "coalesce((SELECT count(*)::int FROM email_event ee \
	WHERE ee.email_log_id = cr.email_log_id AND ee.type = 'clicked'), 0)";
const UNIQUE_CLICK_COUNT_SUBQUERY: &str = "coalesce((SELECT count(DISTINCT ee.metadata->>'url')::int \
	FROM email_event ee WHERE ee.email_log_id = cr.email_log_id AND ee.type = 'clicked' \
	AND coalesce(ee.metadata->>'url', '') <> ''), 0)";

const UNSUBSCRIBED: &str =
	"(cr.skip_reason = 'unsubscribed' OR c.status = 'unsubscribed' OR ev.unsubscribed)";
const BOUNCED: &str = "(cr.status = 'failed' OR el.status = 'bounced' OR ev.bounced)";
/// Truly suppressed: skipped for suppression at send time, or carrying a
/// suppression reason other than a complaint (those are Complained).
const SUPPRESSED: &str = "(cr.skip_reason = 'suppressed' OR (c.suppression_reason IS NOT NULL \
	AND c.suppression_reason <> 'spam_complaint'))";
/// Manually blocked (no suppression reason), never labelled suppressed.
const BLOCKED: &str =
	"(cr.skip_reason = 'blocked' OR (c.status = 'blocked' AND c.suppression_reason IS NULL))";
const COMPLAINED: &str = "(el.status = 'spam' OR c.suppression_reason = 'spam_complaint' \
	OR cr.error ILIKE '%spam%' OR cr.error ILIKE '%complaint%' OR ev.complaint)";
const CLICKED: &str = "(cr.clicked_at IS NOT NULL OR ev.clicks > 0)";

/// The Suppressed tab lists suppressed and blocked recipients.
static SUPPRESSED_TAB: LazyLock<String> = LazyLock::new(|| format!("({SUPPRESSED} OR {BLOCKED})"));
static ANY_ISSUE: LazyLock<String> = LazyLock::new(|| {
	format!(
		"({UNSUBSCRIBED} OR {BOUNCED} OR {} OR {COMPLAINED})",
		*SUPPRESSED_TAB
	)
});

/// The `category` filter's condition.
pub fn category_condition(category: &str) -> Option<&'static str> {
	Some(match category {
		"unsubscribed" => UNSUBSCRIBED,
		"bounced" => BOUNCED,
		"suppressed" => SUPPRESSED_TAB.as_str(),
		"complained" => COMPLAINED,
		"clicked" => CLICKED,
		"all" => ANY_ISSUE.as_str(),
		_ => return None,
	})
}

/// Filters of `GET /v1/{id}/recipients`.
pub struct RecipientFilter<'a> {
	pub campaign_id: &'a str,
	pub organization_id: &'a str,
	pub status: Option<&'a str>,
	pub category: Option<&'a str>,
	/// Trimmed, non-empty.
	pub search: Option<&'a str>,
}

impl RecipientFilter<'_> {
	/// Whether the query needs [`EVENTS_JOIN`].
	fn needs_events(&self) -> bool {
		self.category.is_some()
	}
}

fn push_recipient_from<'a>(q: &mut QueryBuilder<'a, Postgres>, filter: &RecipientFilter<'a>) {
	q.push(RECIPIENT_JOINS);
	if filter.needs_events() {
		q.push(EVENTS_JOIN);
	}
	q.push(" WHERE cr.campaign_id = ");
	q.push_bind(filter.campaign_id);
	q.push(" AND cr.organization_id = ");
	q.push_bind(filter.organization_id);
	if let Some(status) = filter.status {
		q.push(" AND cr.status = ");
		q.push_bind(status);
		q.push("::campaign_recipient_status");
	}
	if let Some(condition) = filter.category.and_then(category_condition) {
		q.push(" AND ");
		q.push(condition);
	}
	if let Some(search) = filter.search {
		let pattern = format!("%{}%", escape_like(search));
		q.push(" AND (");
		let mut any = q.separated(" OR ");
		for column in ["cr.email", "c.first_name", "c.last_name"] {
			any.push(format!("{column} ILIKE "));
			any.push_bind_unseparated(pattern.clone());
			any.push_unseparated(r" ESCAPE '\'");
		}
		q.push(")");
	}
}

/// One page of recipients. The clicked category is ordered by click count
/// (then id, for a stable order); everything else newest first.
pub async fn list_recipients(
	db: &PgPool,
	filter: &RecipientFilter<'_>,
	after: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<RecipientListRow>> {
	let (clicks, unique_clicks) = if filter.needs_events() {
		("coalesce(ev.clicks, 0)", "coalesce(ev.unique_clicks, 0)")
	} else {
		(CLICK_COUNT_SUBQUERY, UNIQUE_CLICK_COUNT_SUBQUERY)
	};
	let mut q = QueryBuilder::new(format!(
		"SELECT cr.id, cr.email, cr.contact_id, cr.status::text AS status, \
		 cr.skip_reason::text AS skip_reason, cr.email_log_id, cr.error, cr.opened_at, \
		 cr.clicked_at, cr.created_at, cr.updated_at, c.first_name AS contact_first_name, \
		 c.last_name AS contact_last_name, c.status::text AS contact_status, \
		 c.suppression_reason::text AS contact_suppression_reason, \
		 el.status::text AS email_log_status, {clicks} AS click_count, \
		 {unique_clicks} AS unique_click_count"
	));
	push_recipient_from(&mut q, filter);
	if filter.category == Some("clicked") {
		q.push(" ORDER BY click_count DESC, cr.id DESC");
	} else {
		push_after(&mut q, after, "cr.created_at", "cr.id");
		q.push(" ORDER BY date_trunc('milliseconds', cr.created_at) DESC, cr.id DESC");
	}
	q.push(" LIMIT ");
	q.push_bind(limit);
	q.push(" OFFSET ");
	q.push_bind(offset);
	q.build_query_as().fetch_all(db).await
}

pub async fn count_recipients(db: &PgPool, filter: &RecipientFilter<'_>) -> sqlx::Result<i64> {
	let mut q = QueryBuilder::new("SELECT count(*)");
	push_recipient_from(&mut q, filter);
	q.build_query_scalar().fetch_one(db).await
}

/// Per-category totals over the whole campaign (no filters), plus the total
/// number of click events.
pub async fn recipient_counts(
	db: &PgPool,
	campaign_id: &str,
	organization_id: &str,
) -> sqlx::Result<RecipientCounts> {
	let sql = format!(
		"SELECT count(*) FILTER (WHERE {UNSUBSCRIBED}) AS unsubscribed, \
		 count(*) FILTER (WHERE {BOUNCED}) AS bounced, \
		 count(*) FILTER (WHERE {suppressed}) AS suppressed, \
		 count(*) FILTER (WHERE {COMPLAINED}) AS complained, \
		 count(*) FILTER (WHERE {CLICKED}) AS clicked, \
		 coalesce(sum(ev.clicks), 0)::bigint AS clicked_total, \
		 count(*) FILTER (WHERE {any}) AS \"all\" \
		 {RECIPIENT_JOINS}{EVENTS_JOIN} \
		 WHERE cr.campaign_id = $1 AND cr.organization_id = $2",
		suppressed = *SUPPRESSED_TAB,
		any = *ANY_ISSUE,
	);
	sqlx::query_as(&sql)
		.bind(campaign_id)
		.bind(organization_id)
		.fetch_one(db)
		.await
}

/// The most links listed. The TS service listed every URL; per-recipient
/// URLs could make that unbounded.
pub const MAX_LINKS: i64 = 1_000;

/// Clicked links of the campaign, most clicked first.
pub async fn clicked_links(
	db: &PgPool,
	campaign_id: &str,
	organization_id: &str,
	search: Option<&str>,
) -> sqlx::Result<Vec<ClickedLink>> {
	let mut q = QueryBuilder::new(
		"SELECT ee.metadata->>'url' AS url, count(*) AS click_count, \
		 count(DISTINCT cr.id) AS unique_click_count \
		 FROM email_event ee JOIN campaign_recipient cr ON cr.email_log_id = ee.email_log_id \
		 WHERE cr.campaign_id = ",
	);
	q.push_bind(campaign_id);
	q.push(" AND cr.organization_id = ");
	q.push_bind(organization_id);
	q.push(" AND ee.type = 'clicked' AND coalesce(ee.metadata->>'url', '') <> ''");
	if let Some(search) = search {
		q.push(" AND ee.metadata->>'url' ILIKE ");
		q.push_bind(format!("%{}%", escape_like(search)));
		q.push(r" ESCAPE '\'");
	}
	q.push(" GROUP BY ee.metadata->>'url' ORDER BY count(*) DESC, ee.metadata->>'url' LIMIT ");
	q.push_bind(MAX_LINKS);
	q.build_query_as().fetch_all(db).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn like_wildcards_are_escaped() {
		assert_eq!(escape_like(r"50%_off\"), r"50\%\_off\\");
	}

	#[test]
	fn every_category_has_a_condition() {
		for category in crate::models::RECIPIENT_CATEGORIES {
			assert!(category_condition(category).is_some(), "{category}");
		}
		assert!(category_condition("blocked").is_none());
	}

	#[test]
	fn millis() {
		let at = DateTime::parse_from_rfc3339("2030-01-02T03:04:05.678912Z")
			.unwrap()
			.with_timezone(&Utc);
		assert_eq!(
			crate::models::iso(to_millis(at)),
			"2030-01-02T03:04:05.678Z"
		);
	}
}
