//! Every query the Kumo subscriber runs. Each one names the organization
//! the record was proven to belong to, so a contact id can never reach
//! across organizations.

use chrono::NaiveDateTime;
use reloop_service::kumomta::SuppressionReason;
use sqlx::{PgConnection, PgPool};

use crate::models::{ids, now_millis};

/// The `email_log` row a record points at, with the user that owns the
/// contacts it creates.
pub struct EmailLogContext {
	pub organization_id: String,
	pub domain_id: String,
	/// `to_emails` as JSON text, only when asked for (the record had no
	/// recipient).
	pub to_emails: Option<String>,
	/// `resolveAndValidateUserId`: `user_id`, else the owner of the API key
	/// (only a key of this organization), and only if that user is still a
	/// member of the organization.
	pub owner_id: Option<String>,
}

/// One round trip for what TS loaded in up to three (email log, API key,
/// membership).
pub async fn email_log_context(
	db: &PgPool,
	email_log_id: &str,
	with_to_emails: bool,
) -> sqlx::Result<Option<EmailLogContext>> {
	let row: Option<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
		"SELECT e.organization_id, e.domain_id, \
		        CASE WHEN $2 THEN e.to_emails::text END, \
		        (SELECT m.user_id FROM member m \
		          WHERE m.organization_id = e.organization_id \
		            AND m.user_id = COALESCE(e.user_id, \
		                (SELECT k.user_id FROM apikey k \
		                  WHERE k.id = e.apikey_id AND k.organization_id = e.organization_id)) \
		          LIMIT 1) \
		   FROM email_log e WHERE e.id = $1",
	)
	.bind(email_log_id)
	.bind(with_to_emails)
	.fetch_optional(db)
	.await?;
	Ok(row.map(
		|(organization_id, domain_id, to_emails, owner_id)| EmailLogContext {
			organization_id,
			domain_id,
			to_emails,
			owner_id,
		},
	))
}

/// The contact the record's recipient maps to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpsertedContact {
	pub id: String,
	/// Inserted or restored from a soft delete (TS `created`).
	pub created: bool,
}

/// Attempts before giving up on a row that keeps changing under us (a
/// concurrent insert, restore or delete each cost one more read).
const UPSERT_ATTEMPTS: usize = 4;

/// `upsertContact`: an existing live contact is returned untouched; a
/// soft-deleted one (a tombstone that keeps an opt-out or a suppression) is
/// restored with its status as it was; otherwise a `subscribed` contact is
/// inserted. Safe under concurrent records for the same address: the
/// unique `(email, organization_id)` key decides who inserts, and only the
/// restore that clears `deleted_at` reports `created`.
pub async fn upsert_contact(
	db: &mut PgConnection,
	email: &str,
	organization_id: &str,
	user_id: &str,
) -> anyhow::Result<UpsertedContact> {
	for _ in 0..UPSERT_ATTEMPTS {
		let existing: Option<(String, bool)> = sqlx::query_as(
			"SELECT id, deleted_at IS NOT NULL FROM contact \
			  WHERE email = $1 AND organization_id = $2 LIMIT 1",
		)
		.bind(email)
		.bind(organization_id)
		.fetch_optional(&mut *db)
		.await?;

		match existing {
			Some((id, false)) => return Ok(UpsertedContact { id, created: false }),
			Some((id, true)) => {
				let now = now_millis();
				let restored: Option<String> = sqlx::query_scalar(
					"UPDATE contact SET deleted_at = NULL, updated_at = $3 \
					  WHERE id = $1 AND organization_id = $2 AND deleted_at IS NOT NULL \
					  RETURNING id",
				)
				.bind(&id)
				.bind(organization_id)
				.bind(now)
				.fetch_optional(&mut *db)
				.await?;
				if restored.is_some() {
					return Ok(UpsertedContact { id, created: true });
				}
				// Restored or deleted by someone else meanwhile: read again.
			}
			None => {
				let now = now_millis();
				let inserted: Option<String> = sqlx::query_scalar(
					"INSERT INTO contact (id, email, organization_id, user_id, status, created_at, updated_at) \
					 VALUES ($1, $2, $3, $4, 'subscribed', $5, $5) \
					 ON CONFLICT (email, organization_id) DO NOTHING \
					 RETURNING id",
				)
				.bind(ids::contact())
				.bind(email)
				.bind(organization_id)
				.bind(user_id)
				.bind(now)
				.fetch_optional(&mut *db)
				.await?;
				if let Some(id) = inserted {
					return Ok(UpsertedContact { id, created: true });
				}
				// Inserted concurrently: read the winner.
			}
		}
	}
	anyhow::bail!("contact row kept changing while upserting")
}

/// `suppressContact`: blocks the contact only while it is `subscribed`, so
/// an unsubscribe, a manual block or an earlier suppression (and its
/// reason) is never overwritten. `unsuppressed_at` is left alone, as in TS.
pub async fn suppress_contact(
	db: &mut PgConnection,
	contact_id: &str,
	organization_id: &str,
	reason: SuppressionReason,
) -> sqlx::Result<bool> {
	let now: NaiveDateTime = now_millis();
	let suppressed: Option<String> = sqlx::query_scalar(
		"UPDATE contact SET status = 'blocked', suppression_reason = $3::suppression_reason, \
		        suppressed_at = $4, updated_at = $4 \
		  WHERE id = $1 AND organization_id = $2 AND status = 'subscribed' \
		  RETURNING id",
	)
	.bind(contact_id)
	.bind(organization_id)
	.bind(reason.as_str())
	.bind(now)
	.fetch_optional(db)
	.await?;
	Ok(suppressed.is_some())
}
