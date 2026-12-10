//! Every SQL query the service runs. Timestamps are written as UTC with
//! millisecond precision, matching what the Bun service (a JS `Date`) wrote.
//!
//! Functions that take `impl PgExecutor` run inside the caller's transaction
//! when given one, so a change and its row lock commit together.

use std::{collections::HashMap, sync::LazyLock};

use chrono::{DateTime, NaiveDateTime, Utc};
use reloop_service::pagination::CursorPosition;
use sqlx::{PgExecutor, PgPool, Postgres, QueryBuilder};

use crate::models::{ApiKeyRow, ApiKeyWithCreator, ApiKeyWithCreatorRow, ScopeView};

/// The `apikey` columns read into [`ApiKeyRow`].
const KEY_COLUMN_NAMES: &[&str] = &[
	"id",
	"name",
	"start",
	"prefix",
	"key",
	"refill_interval",
	"refill_amount",
	"last_refill_at",
	"enabled",
	"rate_limit_enabled",
	"rate_limit_time_window",
	"rate_limit_max",
	"request_count",
	"remaining",
	"last_request",
	"expires_at",
	"created_at",
	"updated_at",
	"permissions",
	"metadata",
	"deleted_at",
];

/// `id, name, ...`, for `SELECT` and `RETURNING` lists.
static KEY_COLUMNS: LazyLock<String> = LazyLock::new(|| KEY_COLUMN_NAMES.join(", "));

/// `apikey` left-joined with the user who created it.
static SELECT_WITH_CREATOR: LazyLock<String> = LazyLock::new(|| {
	let columns = KEY_COLUMN_NAMES
		.iter()
		.map(|c| format!("apikey.{c}"))
		.collect::<Vec<_>>()
		.join(", ");
	format!(
		"SELECT {columns}, \"user\".id AS creator_id, \"user\".name AS creator_name, \
		 \"user\".image AS creator_image, \"user\".email AS creator_email \
		 FROM apikey LEFT JOIN \"user\" ON \"user\".id = apikey.user_id"
	)
});

pub fn now_millis() -> NaiveDateTime {
	let now = Utc::now();
	DateTime::from_timestamp_millis(now.timestamp_millis())
		.unwrap_or(now)
		.naive_utc()
}

/// Values for a new key. Every other column gets the create defaults.
pub struct NewApiKey<'a> {
	pub id: &'a str,
	pub name: &'a str,
	pub start: &'a str,
	pub prefix: &'a str,
	pub hashed_key: &'a str,
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub now: NaiveDateTime,
}

/// Inserts an enabled key, rate limited to 100 requests per 1000 ms with
/// `remaining` at that maximum; the other columns are null or zero.
pub async fn insert_api_key(
	tx: impl PgExecutor<'_>,
	new: NewApiKey<'_>,
) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(&format!(
		"INSERT INTO apikey (id, name, start, prefix, key, organization_id, user_id, \
		 refill_interval, refill_amount, last_refill_at, enabled, rate_limit_enabled, \
		 rate_limit_time_window, rate_limit_max, request_count, remaining, last_request, \
		 expires_at, created_at, updated_at, permissions, metadata) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, NULL, NULL, NULL, true, true, 1000, 100, 0, 100, \
		 NULL, NULL, $8, $8, NULL, NULL) RETURNING {}",
		*KEY_COLUMNS
	))
	.bind(new.id)
	.bind(new.name)
	.bind(new.start)
	.bind(new.prefix)
	.bind(new.hashed_key)
	.bind(new.organization_id)
	.bind(new.user_id)
	.bind(new.now)
	.fetch_optional(tx)
	.await
}

/// The key's row, deleted or not, locked until the transaction ends.
pub async fn lock_api_key(
	tx: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(&format!(
		"SELECT {} FROM apikey WHERE id = $1 AND organization_id = $2 FOR UPDATE",
		*KEY_COLUMNS
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(tx)
	.await
}

pub async fn set_enabled(
	tx: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
	enabled: bool,
) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(&format!(
		"UPDATE apikey SET enabled = $3, updated_at = $4 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL RETURNING {}",
		*KEY_COLUMNS
	))
	.bind(id)
	.bind(organization_id)
	.bind(enabled)
	.bind(now_millis())
	.fetch_optional(tx)
	.await
}

pub async fn rename(
	tx: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
	name: &str,
) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(&format!(
		"UPDATE apikey SET name = $3, updated_at = $4 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL RETURNING {}",
		*KEY_COLUMNS
	))
	.bind(id)
	.bind(organization_id)
	.bind(name)
	.bind(now_millis())
	.fetch_optional(tx)
	.await
}

/// Soft delete: the row stays so email history keeps its foreign key.
pub async fn soft_delete(
	tx: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	sqlx::query_scalar(
		"UPDATE apikey SET enabled = false, deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 RETURNING id",
	)
	.bind(id)
	.bind(organization_id)
	.bind(now_millis())
	.fetch_optional(tx)
	.await
}

/// Replaces the stored hash and display prefix (rotation).
pub async fn set_secret(
	tx: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
	hashed_key: &str,
	start: &str,
) -> sqlx::Result<Option<ApiKeyRow>> {
	sqlx::query_as(&format!(
		"UPDATE apikey SET key = $3, start = $4, updated_at = $5 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL RETURNING {}",
		*KEY_COLUMNS
	))
	.bind(id)
	.bind(organization_id)
	.bind(hashed_key)
	.bind(start)
	.bind(now_millis())
	.fetch_optional(tx)
	.await
}

/// A live (not deleted) key of the organization, with its creator.
pub async fn find_live_with_creator(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<ApiKeyWithCreator>> {
	let row: Option<ApiKeyWithCreatorRow> = sqlx::query_as(&format!(
		"{} WHERE apikey.id = $1 AND apikey.organization_id = $2 \
		 AND apikey.deleted_at IS NULL LIMIT 1",
		*SELECT_WITH_CREATOR
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	Ok(row.map(Into::into))
}

/// Filters of `GET /v1`.
pub struct ListFilter<'a> {
	pub organization_id: &'a str,
	pub enabled: Option<bool>,
	pub user_id: Option<&'a str>,
	/// Case-insensitive substring of the name, start or prefix.
	pub q: Option<&'a str>,
}

/// `text` with LIKE's wildcards escaped, so `%`, `_` and `\` match literally.
pub fn escape_like(text: &str) -> String {
	text.replace('\\', r"\\")
		.replace('%', r"\%")
		.replace('_', r"\_")
}

fn push_filter<'a>(query: &mut QueryBuilder<'a, Postgres>, filter: &ListFilter<'a>) {
	query.push(" WHERE apikey.organization_id = ");
	query.push_bind(filter.organization_id);
	query.push(" AND apikey.deleted_at IS NULL");
	if let Some(enabled) = filter.enabled {
		query.push(" AND apikey.enabled = ");
		query.push_bind(enabled);
	}
	if let Some(user_id) = filter.user_id {
		query.push(" AND apikey.user_id = ");
		query.push_bind(user_id);
	}
	if let Some(q) = filter.q.filter(|q| !q.is_empty()) {
		let pattern = format!("%{}%", escape_like(q));
		query.push(" AND (");
		let mut any_column = query.separated(" OR ");
		for column in ["apikey.name", "apikey.start", "apikey.prefix"] {
			any_column.push(format!("{column} ILIKE "));
			any_column.push_bind_unseparated(pattern.clone());
			any_column.push_unseparated(r" ESCAPE '\'");
		}
		query.push(")");
	}
}

pub async fn count_api_keys(db: &PgPool, filter: &ListFilter<'_>) -> sqlx::Result<i64> {
	let mut query = QueryBuilder::new("SELECT count(*) FROM apikey");
	push_filter(&mut query, filter);
	query.build_query_scalar().fetch_one(db).await
}

/// One page of keys. `order_by` is trusted SQL from `sort.rs`.
pub async fn list_api_keys(
	db: &PgPool,
	filter: &ListFilter<'_>,
	after: Option<&CursorPosition>,
	order_by: &str,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<ApiKeyWithCreator>> {
	let mut query = QueryBuilder::new(SELECT_WITH_CREATOR.as_str());
	push_filter(&mut query, filter);
	if let Some(after) = after {
		// Cursors carry milliseconds, so compare at that precision.
		query.push(" AND (date_trunc('milliseconds', apikey.created_at), apikey.id) < (");
		query.push_bind(after.created_at);
		query.push("::timestamp, ");
		query.push_bind(after.id.clone());
		query.push(")");
	}
	query.push(" ORDER BY ");
	query.push(order_by);
	query.push(" LIMIT ");
	query.push_bind(limit);
	query.push(" OFFSET ");
	query.push_bind(offset);
	let rows: Vec<ApiKeyWithCreatorRow> = query.build_query_as().fetch_all(db).await?;
	Ok(rows.into_iter().map(Into::into).collect())
}

/// `(id, domain name)` of the organization's live domains among `domain_ids`.
pub async fn organization_domains(
	db: &PgPool,
	organization_id: &str,
	domain_ids: &[String],
) -> sqlx::Result<Vec<(String, String)>> {
	sqlx::query_as(
		"SELECT id, domain FROM domain WHERE id = ANY($1) AND organization_id = $2 \
		 AND deleted_at IS NULL",
	)
	.bind(domain_ids)
	.bind(organization_id)
	.fetch_all(db)
	.await
}

/// One validated, normalized restriction, ready to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRow {
	pub domain_id: String,
	pub email: Option<String>,
}

/// Replaces a key's restrictions; none gives it full access.
pub async fn replace_scope(
	tx: &mut sqlx::PgConnection,
	api_key_id: &str,
	organization_id: &str,
	rows: &[ScopeRow],
) -> sqlx::Result<()> {
	sqlx::query("DELETE FROM api_key_scope WHERE api_key_id = $1")
		.bind(api_key_id)
		.execute(&mut *tx)
		.await?;
	if rows.is_empty() {
		return Ok(());
	}
	let mut query = QueryBuilder::<Postgres>::new(
		"INSERT INTO api_key_scope (id, api_key_id, organization_id, domain_id, email) ",
	);
	query.push_values(rows, |mut values, row| {
		values
			.push_bind(format!("aks_{}", cuid2::create_id()))
			.push_bind(api_key_id)
			.push_bind(organization_id)
			.push_bind(row.domain_id.clone())
			.push_bind(row.email.clone());
	});
	query.build().execute(&mut *tx).await?;
	Ok(())
}

#[derive(sqlx::FromRow)]
struct ScopeViewRow {
	api_key_id: String,
	#[sqlx(flatten)]
	view: ScopeView,
}

/// Restrictions for many keys in one query; keys without rows map to an
/// empty list.
pub async fn load_scope_views(
	db: impl PgExecutor<'_>,
	api_key_ids: &[String],
) -> sqlx::Result<HashMap<String, Vec<ScopeView>>> {
	let mut views: HashMap<String, Vec<ScopeView>> = api_key_ids
		.iter()
		.map(|id| (id.clone(), Vec::new()))
		.collect();
	if api_key_ids.is_empty() {
		return Ok(views);
	}
	let rows: Vec<ScopeViewRow> = sqlx::query_as(
		"SELECT api_key_scope.api_key_id, api_key_scope.domain_id, domain.domain, api_key_scope.email \
		 FROM api_key_scope INNER JOIN domain ON domain.id = api_key_scope.domain_id \
		 WHERE api_key_scope.api_key_id = ANY($1) ORDER BY domain.domain, api_key_scope.email",
	)
	.bind(api_key_ids)
	.fetch_all(db)
	.await?;
	for row in rows {
		if let Some(list) = views.get_mut(&row.api_key_id) {
			list.push(row.view);
		}
	}
	Ok(views)
}

pub async fn load_scope_view(
	db: impl PgExecutor<'_>,
	api_key_id: &str,
) -> sqlx::Result<Vec<ScopeView>> {
	let ids = [api_key_id.to_string()];
	Ok(load_scope_views(db, &ids)
		.await?
		.remove(api_key_id)
		.unwrap_or_default())
}

/// Whether the key has any restriction rows. Rows on soft-deleted domains
/// still count, so deleting a domain never widens a key's access.
pub async fn api_key_is_restricted(db: &PgPool, api_key_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM api_key_scope \
		 INNER JOIN domain ON domain.id = api_key_scope.domain_id \
		 WHERE api_key_scope.api_key_id = $1)",
	)
	.bind(api_key_id)
	.fetch_one(db)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn like_wildcards_are_escaped() {
		assert_eq!(escape_like("plain"), "plain");
		assert_eq!(escape_like(r"100%_off\"), r"100\%\_off\\");
	}
}
