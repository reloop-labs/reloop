//! The export's SQL (`export-query.ts`): filters, the count and keyset
//! pages ordered by id.

use serde::Deserialize;
use sqlx::{PgPool, Postgres, QueryBuilder};
use utoipa::{IntoParams, ToSchema};

use super::csv::ExportRow;

pub const BATCH_SIZE: i64 = 1000;
pub const MAX_ROWS: i64 = 200_000;
/// Single-flight lock for a streamed export (seconds).
pub const STREAM_LOCK_TTL_SECONDS: u64 = 120;
/// Longest accepted `search`/id filter. The TS had none; an email column is
/// at most 255 characters, so longer terms can never match anyway.
pub const MAX_FILTER_LEN: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ContactStatus {
	Subscribed,
	Unsubscribed,
	Blocked,
}

impl ContactStatus {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Subscribed => "subscribed",
			Self::Unsubscribed => "unsubscribed",
			Self::Blocked => "blocked",
		}
	}
}

/// `contactExportQuery` / `contactExportEmailBody`. Empty strings are
/// ignored, like the TS `if (query.search)` checks.
#[derive(Debug, Clone, Default, Deserialize, ToSchema, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ExportFilter {
	/// Search by email
	pub search: Option<String>,
	/// Filter by status
	pub status: Option<ContactStatus>,
	/// Filter to contacts enrolled in this channel (status = enrolled)
	pub channel_id: Option<String>,
	/// Filter to contacts in this group
	pub group_id: Option<String>,
}

fn non_empty(value: &Option<String>) -> Option<&str> {
	value.as_deref().filter(|v| !v.is_empty())
}

impl ExportFilter {
	/// JSON-pointer paths of fields over [`MAX_FILTER_LEN`].
	pub fn too_long(&self) -> Vec<&'static str> {
		[
			("/search", &self.search),
			("/channelId", &self.channel_id),
			("/groupId", &self.group_id),
		]
		.into_iter()
		.filter(|(_, v)| {
			v.as_deref()
				.is_some_and(|v| v.chars().count() > MAX_FILTER_LEN)
		})
		.map(|(path, _)| path)
		.collect()
	}
}

/// `ILIKE` metacharacters escaped (the TS escapes `%`, `_` and `\`).
pub fn escape_like(term: &str) -> String {
	let mut out = String::with_capacity(term.len() + 2);
	for ch in term.chars() {
		if matches!(ch, '%' | '_' | '\\') {
			out.push('\\');
		}
		out.push(ch);
	}
	out
}

/// `buildExportConditions`: appends ` WHERE ...` for `contact c`.
fn push_conditions<'a>(
	qb: &mut QueryBuilder<'a, Postgres>,
	organization_id: &'a str,
	filter: &'a ExportFilter,
) {
	qb.push(" WHERE c.organization_id = ")
		.push_bind(organization_id)
		.push(" AND c.deleted_at IS NULL");
	if let Some(status) = filter.status {
		qb.push(" AND c.status = ")
			.push_bind(status.as_str())
			.push("::contact_status");
	}
	if let Some(search) = non_empty(&filter.search) {
		qb.push(" AND c.email ILIKE ")
			.push_bind(format!("%{}%", escape_like(search)))
			.push(" ESCAPE '\\'");
	}
	if let Some(channel_id) = non_empty(&filter.channel_id) {
		qb.push(
			" AND EXISTS (SELECT 1 FROM channel_subscription cs \
			 WHERE cs.contact_id = c.id AND cs.channel_id = ",
		)
		.push_bind(channel_id)
		.push(" AND cs.organization_id = ")
		.push_bind(organization_id)
		.push(" AND cs.status = 'enrolled' AND cs.deleted_at IS NULL)");
	}
	if let Some(group_id) = non_empty(&filter.group_id) {
		qb.push(
			" AND EXISTS (SELECT 1 FROM contact_group cg \
			 WHERE cg.contact_id = c.id AND cg.group_id = ",
		)
		.push_bind(group_id)
		.push(" AND cg.organization_id = ")
		.push_bind(organization_id)
		.push(" AND cg.deleted_at IS NULL)");
	}
}

/// `countExportRows`.
pub async fn count(db: &PgPool, organization_id: &str, filter: &ExportFilter) -> sqlx::Result<i64> {
	let mut qb = QueryBuilder::new("SELECT count(*) FROM contact c");
	push_conditions(&mut qb, organization_id, filter);
	qb.build_query_scalar().fetch_one(db).await
}

/// One keyset page: rows with `id > after`, by id, at most `limit`.
pub async fn page(
	db: &PgPool,
	organization_id: &str,
	filter: &ExportFilter,
	after: Option<&str>,
	limit: i64,
) -> sqlx::Result<Vec<ExportRow>> {
	let mut qb = QueryBuilder::new(
		"SELECT c.id, c.email, c.first_name, c.last_name, c.status::text AS status, \
		 c.created_at, c.updated_at FROM contact c",
	);
	push_conditions(&mut qb, organization_id, filter);
	if let Some(after) = after {
		qb.push(" AND c.id > ").push_bind(after);
	}
	qb.push(" ORDER BY c.id ASC LIMIT ").push_bind(limit);
	qb.build_query_as().fetch_all(db).await
}

/// Walks the export in keyset pages, never past `total` rows (the cap was
/// checked against that count, even if contacts were added since), one
/// rendered CSV chunk per page so memory stays at one page.
pub struct Pager {
	db: PgPool,
	organization_id: String,
	filter: ExportFilter,
	total: i64,
	exported: i64,
	last_id: Option<String>,
	done: bool,
}

impl Pager {
	pub fn new(db: PgPool, organization_id: String, filter: ExportFilter, total: i64) -> Self {
		Self {
			db,
			organization_id,
			filter,
			total,
			exported: 0,
			last_id: None,
			done: false,
		}
	}

	pub fn exported(&self) -> i64 {
		self.exported
	}

	/// The next page as CSV text, or `None` when finished.
	pub async fn next_chunk(&mut self) -> sqlx::Result<Option<String>> {
		if self.done || self.exported >= self.total {
			return Ok(None);
		}
		let limit = BATCH_SIZE.min(self.total - self.exported);
		let rows = page(
			&self.db,
			&self.organization_id,
			&self.filter,
			self.last_id.as_deref(),
			limit,
		)
		.await?;
		if rows.is_empty() {
			self.done = true;
			return Ok(None);
		}
		if (rows.len() as i64) < limit {
			self.done = true;
		}
		let mut chunk = String::with_capacity(rows.len() * 128);
		for row in &rows {
			super::csv::push_row(&mut chunk, row);
		}
		self.exported += rows.len() as i64;
		self.last_id = rows.last().map(|r| r.id.clone());
		Ok(Some(chunk))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn like_terms_are_escaped() {
		assert_eq!(escape_like(r"50%_off\x"), r"50\%\_off\\x");
		assert_eq!(escape_like("plain"), "plain");
	}

	#[test]
	fn sql_has_only_bound_values() {
		let filter = ExportFilter {
			search: Some("a'b".into()),
			status: Some(ContactStatus::Blocked),
			channel_id: Some("chn_1".into()),
			group_id: Some(String::new()),
		};
		let mut qb = QueryBuilder::new("SELECT count(*) FROM contact c");
		push_conditions(&mut qb, "org_1", &filter);
		let sql = qb.sql();
		assert!(!sql.contains("a'b"));
		assert!(sql.contains("c.status = $2::contact_status"));
		assert!(sql.contains("ESCAPE '\\'"));
		assert!(sql.contains("channel_subscription"));
		// Empty group id is ignored, as in the TS.
		assert!(!sql.contains("contact_group"));
	}

	#[test]
	fn long_filters_are_reported() {
		let filter = ExportFilter {
			search: Some("x".repeat(MAX_FILTER_LEN + 1)),
			..Default::default()
		};
		assert_eq!(filter.too_long(), vec!["/search"]);
		assert!(ExportFilter::default().too_long().is_empty());
	}
}
