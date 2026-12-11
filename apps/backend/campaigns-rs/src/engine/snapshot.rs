//! Audience resolution and the recipient snapshot (`snapshot.ts`,
//! `resolve-audience.ts`).
//!
//! Memory stays bounded for any audience size: list audiences are read in
//! keyset pages of [`PAGE`] contacts and inserted page by page; TS loaded the
//! whole organization into memory. CSV lists live in the campaign row and are
//! processed in chunks of the same size.
//!
//! The snapshot is one transaction. TS inserted chunk by chunk and, on a
//! retry, treated any existing rows as a finished snapshot, so a crash
//! mid-snapshot sent the campaign to a partial audience. Here it is all or
//! nothing, serialized per campaign by an advisory lock, and it only
//! commits while the campaign is still `sending` (so a cancel that lands
//! during the snapshot never leaves `pending` rows behind it).

use std::collections::HashMap;

use sqlx::{PgPool, Postgres, Transaction};

use super::{
	audience::{ContactState, exclude_from_snapshot, normalize_csv_emails},
	claim::now,
	model::SendCampaign,
};

const PAGE: i64 = 1_000;

#[derive(Debug)]
pub enum AudienceError {
	/// `CampaignErrors.invalidAudience(why)` (400).
	Invalid(String),
	/// `CampaignErrors.emptyAudience()` (400).
	Empty,
	/// Database or other unexpected failure.
	Internal(anyhow::Error),
}

impl std::fmt::Display for AudienceError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Invalid(why) => write!(f, "Invalid audience: {why}"),
			Self::Empty => f.write_str(
				"No sendable recipients: after suppression and unsubscribe filters, this audience has no recipients.",
			),
			Self::Internal(error) => write!(f, "{error:#}"),
		}
	}
}

impl std::error::Error for AudienceError {}

impl From<sqlx::Error> for AudienceError {
	fn from(error: sqlx::Error) -> Self {
		Self::Internal(error.into())
	}
}

/// Who a list audience is drawn from.
enum Source<'a> {
	All,
	Group(&'a str),
	Channel(&'a str),
}

/// One page of sendable `(contact id, lowercased email)` after `after_id`,
/// marketing unsubscribes and deleted contacts excluded (blocked and
/// suppressed contacts stay in: the send skips and reports them).
async fn list_page(
	db: impl sqlx::PgExecutor<'_>,
	organization_id: &str,
	source: &Source<'_>,
	after_id: &str,
) -> sqlx::Result<Vec<(String, String)>> {
	const KEEP: &str = "c.organization_id = $1 AND c.deleted_at IS NULL
		AND c.status <> 'unsubscribed' AND btrim(c.email) <> '' AND c.id > $2";
	let (sql, target) = match source {
		Source::All => (
			format!(
				"SELECT c.id, lower(btrim(c.email)) FROM contact c
				 WHERE {KEEP} ORDER BY c.id LIMIT {PAGE}"
			),
			None,
		),
		Source::Group(group) => (
			format!(
				"SELECT c.id, lower(btrim(c.email)) FROM contact_group cg
				 JOIN contact c ON c.id = cg.contact_id
				 WHERE cg.group_id = $3 AND cg.organization_id = $1 AND cg.deleted_at IS NULL
				   AND {KEEP} ORDER BY c.id LIMIT {PAGE}"
			),
			Some(*group),
		),
		Source::Channel(channel) => (
			format!(
				"SELECT c.id, lower(btrim(c.email)) FROM channel_subscription cs
				 JOIN contact c ON c.id = cs.contact_id
				 WHERE cs.channel_id = $3 AND cs.organization_id = $1 AND cs.status = 'enrolled'
				   AND cs.deleted_at IS NULL AND {KEEP} ORDER BY c.id LIMIT {PAGE}"
			),
			Some(*channel),
		),
	};
	let mut query = sqlx::query_as(&sql).bind(organization_id).bind(after_id);
	if let Some(target) = target {
		query = query.bind(target);
	}
	query.fetch_all(db).await
}

/// `(lower(email), id, status, suppression_reason)` of a contact.
type ContactMatch = (String, String, String, Option<String>);

/// For one chunk of CSV addresses: the contact to link (or `None`), and
/// whether the address is excluded (any live contact with it unsubscribed).
async fn csv_chunk(
	db: impl sqlx::PgExecutor<'_>,
	organization_id: &str,
	emails: &[String],
) -> sqlx::Result<Vec<(String, Option<String>)>> {
	let rows: Vec<ContactMatch> = sqlx::query_as(
		"SELECT lower(email), id, status::text, suppression_reason::text FROM contact
		 WHERE organization_id = $1 AND lower(email) = ANY($2) AND deleted_at IS NULL
		 ORDER BY id",
	)
	.bind(organization_id)
	.bind(emails)
	.fetch_all(db)
	.await?;
	let mut by_email: HashMap<&str, Vec<&ContactMatch>> = HashMap::new();
	for row in &rows {
		by_email.entry(row.0.as_str()).or_default().push(row);
	}
	let mut out = Vec::with_capacity(emails.len());
	for email in emails {
		let mut linked = None;
		let mut excluded = false;
		let matches = by_email
			.get(email.as_str())
			.map(Vec::as_slice)
			.unwrap_or_default();
		for (_, id, status, suppression) in matches {
			let state = ContactState {
				status: status.clone(),
				suppression_reason: suppression.clone(),
				deleted: false,
			};
			if exclude_from_snapshot(&state) {
				excluded = true;
			} else if linked.is_none() {
				linked = Some(id.clone());
			}
		}
		if !excluded {
			out.push((email.clone(), linked));
		}
	}
	Ok(out)
}

async fn assert_target(
	db: &PgPool,
	organization_id: &str,
	audience_type: &str,
	target: Option<&str>,
) -> Result<(), AudienceError> {
	let (table, label) = match audience_type {
		"group" => ("\"group\"", "Group"),
		"channel" => ("channel", "Channel"),
		_ => return Ok(()),
	};
	let Some(target) = target.filter(|t| !t.is_empty()) else {
		return Err(AudienceError::Invalid(format!(
			"A {audience_type} id is required."
		)));
	};
	let found: bool = sqlx::query_scalar(&format!(
		"SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL)"
	))
	.bind(target)
	.bind(organization_id)
	.fetch_one(db)
	.await?;
	if found {
		Ok(())
	} else {
		Err(AudienceError::Invalid(format!(
			"{label} not found in this organization."
		)))
	}
}

fn source<'a>(campaign: &'a SendCampaign) -> Source<'a> {
	match (
		campaign.audience_type.as_str(),
		campaign.audience_target_id.as_deref(),
	) {
		("group", Some(group)) => Source::Group(group),
		("channel", Some(channel)) => Source::Channel(channel),
		_ => Source::All,
	}
}

async fn load_csv(db: &PgPool, campaign_id: &str) -> Result<Vec<String>, AudienceError> {
	let raw: Option<serde_json::Value> =
		sqlx::query_scalar("SELECT csv_emails FROM campaign WHERE id = $1")
			.bind(campaign_id)
			.fetch_optional(db)
			.await?;
	let list = raw
		.as_ref()
		.and_then(|v| v.as_array())
		.map(|items| items.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
		.unwrap_or_default();
	let emails = normalize_csv_emails(list);
	if emails.is_empty() {
		return Err(AudienceError::Invalid(
			"CSV audience has no valid emails.".into(),
		));
	}
	Ok(emails)
}

async fn insert_rows(
	tx: &mut Transaction<'_, Postgres>,
	campaign: &SendCampaign,
	rows: &[(String, Option<String>)],
) -> sqlx::Result<()> {
	if rows.is_empty() {
		return Ok(());
	}
	let ids: Vec<String> = rows
		.iter()
		.map(|_| format!("crcp_{}", cuid2::create_id()))
		.collect();
	let emails: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
	let contacts: Vec<Option<&str>> = rows.iter().map(|r| r.1.as_deref()).collect();
	let now = now();
	sqlx::query(
		"INSERT INTO campaign_recipient
		   (id, campaign_id, organization_id, contact_id, email, status, created_at, updated_at)
		 SELECT r.id, $4, $5, r.contact_id, r.email, 'pending', $6, $6
		 FROM UNNEST($1::text[], $2::text[], $3::text[]) AS r(id, email, contact_id)
		 ON CONFLICT (campaign_id, email) DO NOTHING",
	)
	.bind(&ids)
	.bind(&emails)
	.bind(&contacts)
	.bind(&campaign.id)
	.bind(&campaign.organization_id)
	.bind(now)
	.execute(&mut **tx)
	.await?;
	Ok(())
}

/// Outcome of [`snapshot`].
#[derive(Debug, PartialEq, Eq)]
pub enum Snapshot {
	/// Recipients exist (now or from an earlier run): send them.
	Ready,
	/// The campaign stopped being `sending` meanwhile (cancelled, deleted);
	/// nothing was written.
	Stopped,
}

/// Freeze the audience into `campaign_recipient` (`snapshotAudience`).
/// No-op when the campaign already has recipients.
pub async fn snapshot(db: &PgPool, campaign: &SendCampaign) -> Result<Snapshot, AudienceError> {
	assert_target(
		db,
		&campaign.organization_id,
		&campaign.audience_type,
		campaign.audience_target_id.as_deref(),
	)
	.await?;
	let csv = if campaign.audience_type == "csv" {
		Some(load_csv(db, &campaign.id).await?)
	} else {
		None
	};

	let mut tx = db.begin().await?;
	sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('campaign-snapshot:' || $1, 0))")
		.bind(&campaign.id)
		.execute(&mut *tx)
		.await?;
	let exists: bool = sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM campaign_recipient WHERE campaign_id = $1)",
	)
	.bind(&campaign.id)
	.fetch_one(&mut *tx)
	.await?;
	if exists {
		tx.commit().await?;
		return Ok(Snapshot::Ready);
	}

	if let Some(emails) = csv {
		for chunk in emails.chunks(PAGE as usize) {
			let rows = csv_chunk(&mut *tx, &campaign.organization_id, chunk).await?;
			insert_rows(&mut tx, campaign, &rows).await?;
		}
	} else {
		let source = source(campaign);
		let mut after = String::new();
		loop {
			let page = list_page(&mut *tx, &campaign.organization_id, &source, &after).await?;
			let Some(last) = page.last() else { break };
			after = last.0.clone();
			let full = page.len() as i64 == PAGE;
			let rows: Vec<(String, Option<String>)> = page
				.into_iter()
				.map(|(id, email)| (email, Some(id)))
				.collect();
			insert_rows(&mut tx, campaign, &rows).await?;
			if !full {
				break;
			}
		}
	}

	let count: i64 = sqlx::query_scalar(
		"SELECT count(*) FROM campaign_recipient WHERE campaign_id = $1 AND status = 'pending'",
	)
	.bind(&campaign.id)
	.fetch_one(&mut *tx)
	.await?;
	if count == 0 {
		tx.rollback().await?;
		return Err(AudienceError::Empty);
	}
	// Takes the campaign row lock: a cancel either committed before (we
	// roll back) or waits and then skips every row we inserted.
	let still_sending = sqlx::query(
		"UPDATE campaign SET recipient_count = $2, updated_at = $3
		 WHERE id = $1 AND status = 'sending' AND deleted_at IS NULL RETURNING id",
	)
	.bind(&campaign.id)
	.bind(count as i32)
	.bind(now())
	.fetch_optional(&mut *tx)
	.await?;
	if still_sending.is_none() {
		tx.rollback().await?;
		return Ok(Snapshot::Stopped);
	}
	tx.commit().await?;
	Ok(Snapshot::Ready)
}

/// `previewAudienceCount`: checks the audience without freezing it and
/// records its current size for display. Counts in SQL (bounded memory).
pub async fn preview_count(db: &PgPool, campaign: &SendCampaign) -> Result<i64, AudienceError> {
	assert_target(
		db,
		&campaign.organization_id,
		&campaign.audience_type,
		campaign.audience_target_id.as_deref(),
	)
	.await?;
	let count: i64 = if campaign.audience_type == "csv" {
		let emails = load_csv(db, &campaign.id).await?;
		let mut n = 0;
		for chunk in emails.chunks(PAGE as usize) {
			n += csv_chunk(db, &campaign.organization_id, chunk).await?.len() as i64;
		}
		n
	} else {
		const KEEP: &str = "c.organization_id = $1 AND c.deleted_at IS NULL
			AND c.status <> 'unsubscribed' AND btrim(c.email) <> ''";
		let sql = match source(campaign) {
			Source::All => {
				format!("SELECT count(DISTINCT lower(btrim(c.email))) FROM contact c WHERE {KEEP}")
			}
			Source::Group(_) => format!(
				"SELECT count(DISTINCT lower(btrim(c.email))) FROM contact_group cg
				 JOIN contact c ON c.id = cg.contact_id
				 WHERE cg.group_id = $2 AND cg.organization_id = $1 AND cg.deleted_at IS NULL AND {KEEP}"
			),
			Source::Channel(_) => format!(
				"SELECT count(DISTINCT lower(btrim(c.email))) FROM channel_subscription cs
				 JOIN contact c ON c.id = cs.contact_id
				 WHERE cs.channel_id = $2 AND cs.organization_id = $1 AND cs.status = 'enrolled'
				   AND cs.deleted_at IS NULL AND {KEEP}"
			),
		};
		let mut query = sqlx::query_scalar(&sql).bind(&campaign.organization_id);
		if let Some(target) = campaign.audience_target_id.as_deref()
			&& campaign.audience_type != "all"
		{
			query = query.bind(target);
		}
		query.fetch_one(db).await?
	};
	if count == 0 {
		return Err(AudienceError::Empty);
	}
	sqlx::query("UPDATE campaign SET recipient_count = $2, updated_at = $3 WHERE id = $1")
		.bind(&campaign.id)
		.bind(count as i32)
		.bind(now())
		.execute(db)
		.await?;
	Ok(count)
}
