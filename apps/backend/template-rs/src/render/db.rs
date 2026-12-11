//! The SQL thumbnails need: `templateModel.findByIdAndOrg` (only the
//! thumbnail column), `templateVersionModel.getLatestVersion` (only its
//! HTML) and `templateModel.update({ thumbnailUrl })`.

use chrono::{SubsecRound, Utc};
use sqlx::PgPool;

/// `Some(thumbnail_url)` for a live template of the organization, `None`
/// when there is no such template.
pub async fn find_thumbnail_url(
	db: &PgPool,
	template_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<Option<String>>> {
	sqlx::query_scalar::<_, Option<String>>(
		"SELECT thumbnail_url FROM template WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL",
	)
	.bind(template_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// The HTML of the template's highest version, if any version exists.
pub async fn latest_rendered_html(db: &PgPool, template_id: &str) -> sqlx::Result<Option<String>> {
	Ok(sqlx::query_scalar::<_, Option<String>>(
		"SELECT rendered_html FROM template_version WHERE template_id = $1 ORDER BY version DESC LIMIT 1",
	)
	.bind(template_id)
	.fetch_optional(db)
	.await?
	.flatten())
}

/// Store the thumbnail URL. Scoped by organization as well as id (the TS
/// `update` matched the id alone); drizzle's `$onUpdate` bumped
/// `updated_at`, so this does too.
pub async fn set_thumbnail_url(
	db: &PgPool,
	template_id: &str,
	organization_id: &str,
	url: &str,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE template SET thumbnail_url = $1, updated_at = $2 WHERE id = $3 AND organization_id = $4",
	)
	.bind(url)
	.bind(Utc::now().naive_utc().trunc_subsecs(3))
	.bind(template_id)
	.bind(organization_id)
	.execute(db)
	.await?;
	Ok(())
}
