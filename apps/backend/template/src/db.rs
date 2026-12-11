//! Every SQL query the service runs (`template.model.ts`,
//! `template-version.model.ts`, `utils/slug.ts`).
//!
//! Unlike TS, updates and deletes name the organization in their `WHERE` as
//! well as the id (porting plan §5.13), and version changes run in a
//! transaction that locks the parent template row (§5.9, see
//! [`lock_template`]).

use chrono::{DateTime, NaiveDateTime, Utc};
use reloop_service::{ApiError, ApiResult, pagination::CursorPosition};
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, QueryBuilder};

use crate::{
	errors,
	models::{TemplateRow, VersionAuthor, VersionRow},
	slug::{first_free, to_template_slug},
};

/// The `template` columns read into [`TemplateRow`], the enum as text.
pub const TEMPLATE_COLUMNS: &str = "id, name, slug, description, subject, from_email, reply_to, \
	preview_text, organization_id, created_by_user_id, status::text AS status, content, variables, \
	current_version, thumbnail_url, is_default, deleted_at, created_at, updated_at";

/// The `template_version` columns read into [`VersionRow`].
pub const VERSION_COLUMNS: &str = "id, template_id, version, name, is_major, subject, from_email, \
	reply_to, preview_text, description, content, variables, rendered_html, created_by_user_id, \
	created_at";

/// The partial unique index on `(organization_id, slug)` of live templates.
pub const SLUG_CONSTRAINT: &str = "template_unique_org_slug";
/// Attempts at a generated slug when concurrent creates keep taking it.
const SLUG_RETRIES: usize = 5;

pub fn now_millis() -> NaiveDateTime {
	let now = Utc::now();
	DateTime::from_timestamp_millis(now.timestamp_millis())
		.unwrap_or(now)
		.naive_utc()
}

pub fn new_template_id() -> String {
	format!("tmpl_{}", cuid2::create_id())
}

pub fn new_version_id() -> String {
	format!("tmpl_ver_{}", cuid2::create_id())
}

/// `text` with LIKE's wildcards escaped, so `%`, `_` and `\` match literally.
pub fn escape_like(text: &str) -> String {
	text.replace('\\', r"\\")
		.replace('%', r"\%")
		.replace('_', r"\_")
}

/// `isTemplateSlugConflict`: a unique violation on the org/slug index.
pub fn is_slug_conflict(error: &sqlx::Error) -> bool {
	error.as_database_error().is_some_and(|e| {
		e.code().as_deref() == Some("23505") && e.constraint() == Some(SLUG_CONSTRAINT)
	})
}

/// `findByIdAndOrg`: a live template of the organization.
pub async fn find_template(
	db: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<TemplateRow>> {
	sqlx::query_as(&format!(
		"SELECT {TEMPLATE_COLUMNS} FROM template \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// [`find_template`], locking the row until the transaction ends. Version
/// changes of one template take this lock first, so they run one at a time:
/// two concurrent saves can no longer get the same version number, and the
/// parent's `current_version` / `variables` follow the last one committed.
/// (A unique index on `(template_id, version)` would be the real guarantee;
/// it needs a migration.)
pub async fn lock_template(
	tx: &mut PgConnection,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<TemplateRow>> {
	sqlx::query_as(&format!(
		"SELECT {TEMPLATE_COLUMNS} FROM template \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1 FOR UPDATE"
	))
	.bind(id)
	.bind(organization_id)
	.fetch_optional(tx)
	.await
}

/// `findBySlugAndOrg`.
pub async fn find_template_by_slug(
	db: &PgPool,
	slug: &str,
	organization_id: &str,
) -> sqlx::Result<Option<TemplateRow>> {
	sqlx::query_as(&format!(
		"SELECT {TEMPLATE_COLUMNS} FROM template \
		 WHERE slug = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(slug)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// `hasPublishedVersion`.
pub async fn has_published_version(db: &PgPool, template_id: &str) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM template_version WHERE template_id = $1 AND is_major)",
	)
	.bind(template_id)
	.fetch_one(db)
	.await
}

/// One page of the organization's live templates, newest first, with one
/// extra row to tell whether there are more. With a cursor the offset is 0.
pub async fn list_templates(
	db: &PgPool,
	organization_id: &str,
	limit: i64,
	offset: i64,
	cursor: Option<&CursorPosition>,
) -> sqlx::Result<Vec<TemplateRow>> {
	let mut q: QueryBuilder<Postgres> = QueryBuilder::new(format!(
		"SELECT {TEMPLATE_COLUMNS} FROM template WHERE organization_id = "
	));
	q.push_bind(organization_id);
	q.push(" AND deleted_at IS NULL");
	if let Some(cursor) = cursor {
		q.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(cursor.created_at)
			.push("::timestamp, ")
			.push_bind(&cursor.id)
			.push(")");
	}
	q.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ")
		.push_bind(limit + 1)
		.push(" OFFSET ")
		.push_bind(offset);
	q.build_query_as().fetch_all(db).await
}

/// `isTemplateSlugTaken`.
pub async fn slug_taken(
	db: &PgPool,
	organization_id: &str,
	slug: &str,
	exclude_template_id: Option<&str>,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM template WHERE organization_id = $1 AND slug = $2 \
		 AND deleted_at IS NULL AND ($3::text IS NULL OR id <> $3))",
	)
	.bind(organization_id)
	.bind(slug)
	.bind(exclude_template_id)
	.fetch_one(db)
	.await
}

/// `uniqueTemplateSlug`: the first free slug for `name` in the organization:
/// `welcome-email`, then `welcome-email-2`, ... The unique index is the real
/// guarantee; callers retry on a conflict when two creates race.
pub async fn unique_slug(
	db: &PgPool,
	organization_id: &str,
	name: &str,
	exclude_template_id: Option<&str>,
) -> sqlx::Result<String> {
	let base = to_template_slug(name);
	let taken: Vec<String> = sqlx::query_scalar(
		"SELECT slug FROM template WHERE organization_id = $1 AND deleted_at IS NULL \
		 AND (slug = $2 OR slug LIKE $3 ESCAPE '\\') AND ($4::text IS NULL OR id <> $4)",
	)
	.bind(organization_id)
	.bind(&base)
	.bind(format!("{}-%", escape_like(&base)))
	.bind(exclude_template_id)
	.fetch_all(db)
	.await?;
	Ok(first_free(&base, &taken))
}

/// A template to insert; the slug is chosen by [`insert_with_slug`].
pub struct NewTemplate<'a> {
	pub name: &'a str,
	pub description: Option<&'a str>,
	pub subject: Option<&'a str>,
	pub from_email: Option<&'a str>,
	pub reply_to: Option<&'a str>,
	pub organization_id: &'a str,
	pub created_by_user_id: &'a str,
	pub content: Value,
	pub variables: Option<Value>,
	pub thumbnail_url: Option<&'a str>,
	pub status: &'static str,
}

async fn insert_template(
	db: &PgPool,
	new: &NewTemplate<'_>,
	slug: &str,
) -> sqlx::Result<TemplateRow> {
	sqlx::query_as(&format!(
		"INSERT INTO template (id, name, slug, description, subject, from_email, reply_to, \
		 organization_id, created_by_user_id, status, content, variables, thumbnail_url, \
		 created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::template_status, $11, $12, $13, $14, $14) \
		 RETURNING {TEMPLATE_COLUMNS}"
	))
	.bind(new_template_id())
	.bind(new.name)
	.bind(slug)
	.bind(new.description)
	.bind(new.subject)
	.bind(new.from_email)
	.bind(new.reply_to)
	.bind(new.organization_id)
	.bind(new.created_by_user_id)
	.bind(new.status)
	.bind(&new.content)
	.bind(&new.variables)
	.bind(new.thumbnail_url)
	.bind(now_millis())
	.fetch_one(db)
	.await
}

/// `insertWithSlug`: inserts with an org-unique slug. An explicit slug that
/// is taken is a 409; a generated one is regenerated when a concurrent
/// insert took it first.
pub async fn insert_with_slug(
	db: &PgPool,
	new: &NewTemplate<'_>,
	explicit_slug: Option<&str>,
) -> ApiResult<TemplateRow> {
	let mut attempt = 0;
	loop {
		let slug = match explicit_slug {
			Some(slug) => slug.to_string(),
			None => unique_slug(db, new.organization_id, new.name, None)
				.await
				.map_err(ApiError::internal)?,
		};
		match insert_template(db, new, &slug).await {
			Ok(row) => return Ok(row),
			Err(error) if is_slug_conflict(&error) => {
				if let Some(slug) = explicit_slug {
					return Err(errors::slug_taken(slug));
				}
				if attempt >= SLUG_RETRIES {
					return Err(ApiError::internal(error));
				}
				attempt += 1;
			}
			Err(error) => return Err(ApiError::internal(error)),
		}
	}
}

/// The columns an update changes; `None` leaves a column alone.
/// `updated_at` is always set (drizzle's `$onUpdate`).
#[derive(Debug, Default, Clone)]
pub struct TemplatePatch {
	pub name: Option<String>,
	pub slug: Option<String>,
	pub description: Option<String>,
	pub subject: Option<String>,
	pub from_email: Option<String>,
	pub reply_to: Option<String>,
	pub preview_text: Option<String>,
	pub content: Option<Value>,
	pub variables: Option<Value>,
	pub status: Option<&'static str>,
	pub current_version: Option<i32>,
}

/// `templateModel.update`, scoped to the organization. `Ok(None)` when the
/// template is gone. A taken slug is a database error for the caller to
/// map ([`is_slug_conflict`]).
pub async fn update_template(
	db: impl PgExecutor<'_>,
	id: &str,
	organization_id: &str,
	patch: &TemplatePatch,
) -> sqlx::Result<Option<TemplateRow>> {
	let mut q: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE template SET updated_at = ");
	q.push_bind(now_millis());
	macro_rules! set {
		($field:ident, $column:literal) => {
			if let Some(value) = &patch.$field {
				q.push(concat!(", ", $column, " = ")).push_bind(value);
			}
		};
	}
	set!(name, "name");
	set!(slug, "slug");
	set!(description, "description");
	set!(subject, "subject");
	set!(from_email, "from_email");
	set!(reply_to, "reply_to");
	set!(preview_text, "preview_text");
	set!(content, "content");
	set!(variables, "variables");
	set!(current_version, "current_version");
	if let Some(status) = patch.status {
		q.push(", status = ")
			.push_bind(status)
			.push("::template_status");
	}
	q.push(" WHERE id = ")
		.push_bind(id)
		.push(" AND organization_id = ")
		.push_bind(organization_id)
		.push(" AND deleted_at IS NULL RETURNING ")
		.push(TEMPLATE_COLUMNS);
	q.build_query_as().fetch_optional(db).await
}

/// `softDelete`, scoped to the organization. The id, or `None` when the
/// template was already gone.
pub async fn soft_delete(
	db: &PgPool,
	id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<String>> {
	let now = now_millis();
	sqlx::query_scalar(
		"UPDATE template SET deleted_at = $3, updated_at = $3 \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL RETURNING id",
	)
	.bind(id)
	.bind(organization_id)
	.bind(now)
	.fetch_optional(db)
	.await
}

/// `listByTemplate`: newest first, each with its author.
pub async fn list_versions(
	db: &PgPool,
	template_id: &str,
) -> sqlx::Result<Vec<(VersionRow, Option<VersionAuthor>)>> {
	#[derive(sqlx::FromRow)]
	struct Row {
		#[sqlx(flatten)]
		version: VersionRow,
		author_id: Option<String>,
		author_name: Option<String>,
		author_email: Option<String>,
		author_image: Option<String>,
	}
	let columns = VERSION_COLUMNS
		.split(", ")
		.map(|c| format!("v.{}", c.trim()))
		.collect::<Vec<_>>()
		.join(", ");
	let rows: Vec<Row> = sqlx::query_as(&format!(
		"SELECT {columns}, u.id AS author_id, u.name AS author_name, u.email AS author_email, \
		 u.image AS author_image \
		 FROM template_version v LEFT JOIN \"user\" u ON u.id = v.created_by_user_id \
		 WHERE v.template_id = $1 ORDER BY v.version DESC, v.id DESC"
	))
	.bind(template_id)
	.fetch_all(db)
	.await?;
	Ok(rows
		.into_iter()
		.map(|row| {
			let author = match (row.author_id, row.author_email) {
				(Some(id), Some(email)) => Some(VersionAuthor {
					id,
					name: row.author_name,
					email,
					image: row.author_image,
				}),
				_ => None,
			};
			(row.version, author)
		})
		.collect())
}

/// A version of `template_id` (`findById` plus the TS ownership check).
pub async fn find_version(
	db: impl PgExecutor<'_>,
	id: &str,
	template_id: &str,
) -> sqlx::Result<Option<VersionRow>> {
	sqlx::query_as(&format!(
		"SELECT {VERSION_COLUMNS} FROM template_version WHERE id = $1 AND template_id = $2"
	))
	.bind(id)
	.bind(template_id)
	.fetch_optional(db)
	.await
}

pub async fn delete_version(
	db: impl PgExecutor<'_>,
	id: &str,
	template_id: &str,
) -> sqlx::Result<Option<VersionRow>> {
	sqlx::query_as(&format!(
		"DELETE FROM template_version WHERE id = $1 AND template_id = $2 \
		 RETURNING {VERSION_COLUMNS}"
	))
	.bind(id)
	.bind(template_id)
	.fetch_optional(db)
	.await
}

/// The latest version's `rendered_html` (`getLatestVersion`), `None` when
/// the template has no versions or the latest has no HTML.
pub async fn latest_rendered_html(db: &PgPool, template_id: &str) -> sqlx::Result<Option<String>> {
	let html: Option<Option<String>> = sqlx::query_scalar(
		"SELECT rendered_html FROM template_version WHERE template_id = $1 \
		 ORDER BY version DESC, id DESC LIMIT 1",
	)
	.bind(template_id)
	.fetch_optional(db)
	.await?;
	Ok(html.flatten())
}

/// The next version number and the published / draft counts so far
/// (`getNextVersionNumber`, `countPublishedByTemplate`,
/// `countDraftsByTemplate`). Call under [`lock_template`].
pub async fn version_counts(
	tx: &mut PgConnection,
	template_id: &str,
) -> sqlx::Result<(i32, i64, i64)> {
	sqlx::query_as(
		"SELECT COALESCE(MAX(version), 0) + 1, COUNT(*) FILTER (WHERE is_major), \
		 COUNT(*) FILTER (WHERE NOT is_major) FROM template_version WHERE template_id = $1",
	)
	.bind(template_id)
	.fetch_one(tx)
	.await
}

pub struct NewVersion<'a> {
	pub template_id: &'a str,
	pub version: i32,
	pub name: &'a str,
	pub is_major: bool,
	pub subject: Option<&'a str>,
	pub from_email: Option<&'a str>,
	pub reply_to: Option<&'a str>,
	pub preview_text: Option<&'a str>,
	pub description: Option<&'a str>,
	pub content: Value,
	pub variables: Value,
	pub rendered_html: Option<&'a str>,
	pub created_by_user_id: &'a str,
}

pub async fn insert_version(
	tx: &mut PgConnection,
	new: &NewVersion<'_>,
) -> sqlx::Result<VersionRow> {
	sqlx::query_as(&format!(
		"INSERT INTO template_version (id, template_id, version, name, is_major, subject, \
		 from_email, reply_to, preview_text, description, content, variables, rendered_html, \
		 created_by_user_id, created_at) \
		 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
		 RETURNING {VERSION_COLUMNS}"
	))
	.bind(new_version_id())
	.bind(new.template_id)
	.bind(new.version)
	.bind(new.name)
	.bind(new.is_major)
	.bind(new.subject)
	.bind(new.from_email)
	.bind(new.reply_to)
	.bind(new.preview_text)
	.bind(new.description)
	.bind(&new.content)
	.bind(&new.variables)
	.bind(new.rendered_html)
	.bind(new.created_by_user_id)
	.bind(now_millis())
	.fetch_one(tx)
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn ids_have_the_drizzle_prefixes() {
		assert!(new_template_id().starts_with("tmpl_"));
		assert!(new_version_id().starts_with("tmpl_ver_"));
		assert_ne!(new_template_id(), new_template_id());
	}

	#[test]
	fn like_wildcards_are_escaped() {
		assert_eq!(escape_like(r"a_b%c\d"), r"a\_b\%c\\d");
	}

	#[test]
	fn timestamps_have_millisecond_precision() {
		assert_eq!(
			now_millis().and_utc().timestamp_subsec_nanos() % 1_000_000,
			0
		);
	}
}
