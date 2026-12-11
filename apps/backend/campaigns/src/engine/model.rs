//! Rows the engine reads.

use sqlx::{FromRow, PgPool};

/// The campaign columns a send needs (everything but the TipTap document
/// and the CSV list, which can be large).
#[derive(Debug, Clone, FromRow)]
pub struct SendCampaign {
	pub id: String,
	pub organization_id: String,
	pub user_id: String,
	pub status: String,
	pub subject: String,
	pub from_name: String,
	pub from_email: String,
	pub reply_to: Option<String>,
	pub audience_type: String,
	pub audience_target_id: Option<String>,
	pub template_id: Option<String>,
	pub content_html: String,
	pub deleted: bool,
}

const SEND_CAMPAIGN_COLUMNS: &str = "id, organization_id, user_id, status::text AS status, subject,
	from_name, from_email, reply_to, audience_type::text AS audience_type, audience_target_id,
	template_id, content_html, deleted_at IS NOT NULL AS deleted";

impl SendCampaign {
	/// Live campaign in `sending` state (not deleted), else `None`.
	pub fn is_sending(&self) -> bool {
		self.status == "sending" && !self.deleted
	}

	/// `from` as mail gets it. CR/LF in the display name are flattened so a
	/// stored name can never inject a header line.
	pub fn sender(&self) -> String {
		if self.from_name.is_empty() {
			self.from_email.clone()
		} else {
			let name: String = self
				.from_name
				.chars()
				.map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
				.collect();
			format!("{name} <{}>", self.from_email)
		}
	}
}

pub async fn load_campaign(db: &PgPool, campaign_id: &str) -> sqlx::Result<Option<SendCampaign>> {
	sqlx::query_as(&format!(
		"SELECT {SEND_CAMPAIGN_COLUMNS} FROM campaign WHERE id = $1"
	))
	.bind(campaign_id)
	.fetch_optional(db)
	.await
}

/// A recipient row as the batch loop sees it.
#[derive(Debug, Clone, FromRow)]
pub struct RecipientRow {
	pub id: String,
	pub email: String,
	pub contact_id: Option<String>,
}

/// The contact fields merge tags use. Org-scoped.
#[derive(Debug, Clone, FromRow)]
pub struct MergeContact {
	pub id: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
}

pub async fn load_merge_contact(
	db: &PgPool,
	contact_id: &str,
	organization_id: &str,
) -> sqlx::Result<Option<MergeContact>> {
	sqlx::query_as(
		"SELECT id, first_name, last_name FROM contact
		 WHERE id = $1 AND organization_id = $2",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}
