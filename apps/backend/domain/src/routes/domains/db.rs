//! SQL for the domain CRUD routes (group `domains`). Shared row types and
//! the domain-with-records query are in `crate::shared::rows`.

use std::collections::HashMap;

use chrono::NaiveDateTime;
use reloop_service::pagination::CursorPosition;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, QueryBuilder};

use crate::shared::{
	dns_record_generator::GeneratedRecord,
	rows::{
		DNS_RECORD_COLUMNS, DOMAIN_COLUMNS, DnsRecordRow, DomainRow, DomainWithRecords,
		live_dns_records, new_dns_record_id,
	},
};

// ── create ───────────────────────────────────────────────────────────────

/// Step 1: the org's live domain with this name, compared lower-case.
pub async fn find_live_by_lower_name<'e>(
	db: impl PgExecutor<'e>,
	normalized: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(&format!(
		"SELECT {DOMAIN_COLUMNS} FROM domain \
		 WHERE lower(domain) = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(normalized)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Step 1: the org's domain row (deleted or not) with exactly this name.
pub async fn find_by_exact_name<'e>(
	db: impl PgExecutor<'e>,
	domain: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(&format!(
		"SELECT {DOMAIN_COLUMNS} FROM domain WHERE domain = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(domain)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Step 1: the org's domain row (deleted or not) with this name, compared
/// lower-case.
pub async fn find_by_lower_name<'e>(
	db: impl PgExecutor<'e>,
	normalized: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainRow>> {
	sqlx::query_as(&format!(
		"SELECT {DOMAIN_COLUMNS} FROM domain WHERE lower(domain) = $1 AND organization_id = $2 LIMIT 1"
	))
	.bind(normalized)
	.bind(organization_id)
	.fetch_optional(db)
	.await
}

/// Steps 2 and 6: the org's live domain with exactly this name, with its
/// live DNS records (no private key).
pub async fn find_live_by_name_with_records(
	db: &PgPool,
	domain: &str,
	organization_id: &str,
) -> sqlx::Result<Option<DomainWithRecords>> {
	let row: Option<DomainRow> = sqlx::query_as(&format!(
		"SELECT {DOMAIN_COLUMNS} FROM domain \
		 WHERE domain = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1"
	))
	.bind(domain)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;
	let Some(domain) = row else {
		return Ok(None);
	};
	let dns_records = live_dns_records(db, &domain.id).await?;
	Ok(Some(DomainWithRecords {
		domain,
		dns_records,
	}))
}

/// The settings create / undelete write.
#[derive(Debug, Clone)]
pub struct DomainSettings<'a> {
	pub custom_return_path: &'a str,
	pub tracking_subdomain: &'a str,
	pub click_tracking: bool,
	pub open_tracking: bool,
	pub tls: &'a str,
	pub sending_email: bool,
	pub receiving_email: bool,
	pub registered_at: Option<NaiveDateTime>,
}

/// Step 2: revive a soft-deleted domain.
pub async fn undelete_domain(
	conn: &mut PgConnection,
	domain_id: &str,
	settings: &DomainSettings<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain SET deleted_at = NULL, updated_at = $2, created_at = $2, \
		 status = 'pending'::domain_status, custom_return_path = $3, tracking_subdomain = $4, \
		 is_click_tracking_enabled = $5, is_open_tracking_enabled = $6, tls = $7::tls_mode, \
		 is_sending_email_enabled = $8, is_receiving_email_enabled = $9, \
		 registered_at = $10, registration_age_checked_at = $2 \
		 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(now)
	.bind(settings.custom_return_path)
	.bind(settings.tracking_subdomain)
	.bind(settings.click_tracking)
	.bind(settings.open_tracking)
	.bind(settings.tls)
	.bind(settings.sending_email)
	.bind(settings.receiving_email)
	.bind(settings.registered_at)
	.execute(conn)
	.await?;
	Ok(())
}

/// Step 2: revive every DNS record of the domain.
pub async fn undelete_dns_records(
	conn: &mut PgConnection,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET deleted_at = NULL, updated_at = $2 WHERE domain_id = $1",
	)
	.bind(domain_id)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// Step 4: the new domain row.
#[allow(clippy::too_many_arguments)]
pub async fn insert_domain(
	conn: &mut PgConnection,
	domain_id: &str,
	user_id: &str,
	organization_id: &str,
	domain: &str,
	settings: &DomainSettings<'_>,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"INSERT INTO domain (id, user_id, organization_id, domain, status, user_verified_domain, \
		 system_verified, custom_return_path, tracking_subdomain, is_click_tracking_enabled, \
		 is_open_tracking_enabled, tls, is_sending_email_enabled, is_receiving_email_enabled, \
		 registered_at, registration_age_checked_at, created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, 'pending'::domain_status, false, false, $5, $6, $7, $8, \
		 $9::tls_mode, $10, $11, $12, $13, $13, $13)",
	)
	.bind(domain_id)
	.bind(user_id)
	.bind(organization_id)
	.bind(domain)
	.bind(settings.custom_return_path)
	.bind(settings.tracking_subdomain)
	.bind(settings.click_tracking)
	.bind(settings.open_tracking)
	.bind(settings.tls)
	.bind(settings.sending_email)
	.bind(settings.receiving_email)
	.bind(settings.registered_at)
	.bind(now)
	.execute(conn)
	.await?;
	Ok(())
}

/// One row of step 5's insert.
#[derive(Debug, Clone)]
pub struct NewDnsRecord<'a> {
	pub record: &'a GeneratedRecord,
	/// `recordTypeName`: `DKIM`, `SPF`, `DMARC`, `MX`, `CNAME`.
	pub record_type_name: &'static str,
	/// `sending`, `receiving`, `tracking`.
	pub purpose: &'static str,
	/// `privateKey` (DKIM only).
	pub with_private_key: bool,
	/// `priority` is written (DKIM, MX, CNAME); SPF and DMARC leave it null.
	pub with_priority: bool,
}

/// Step 5: one multi-row insert. `ttl`, `status`, `created_at` and
/// `updated_at` take their column defaults, as in the TS insert.
pub async fn insert_dns_records(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
	user_id: &str,
	domain: &str,
	records: &[NewDnsRecord<'_>],
) -> sqlx::Result<()> {
	let mut builder: QueryBuilder<Postgres> = QueryBuilder::new(
		"INSERT INTO domain_dns_record (id, domain_id, organization_id, user_id, domain, \
		 record_type, name, fqdn, value, priority, private_key, record_type_name, purpose) ",
	);
	builder.push_values(records, |mut row, new| {
		row.push_bind(new_dns_record_id())
			.push_bind(domain_id)
			.push_bind(organization_id)
			.push_bind(user_id)
			.push_bind(domain)
			.push_bind(new.record.record_type)
			.push_unseparated("::dns_record_type")
			.push_bind(new.record.name.clone())
			.push_bind(new.record.fqdn.clone())
			.push_bind(new.record.value.clone())
			.push_bind(if new.with_priority {
				new.record.priority
			} else {
				None
			})
			.push_bind(if new.with_private_key {
				new.record.private_key.clone()
			} else {
				None
			})
			.push_bind(new.record_type_name)
			.push_unseparated("::dns_record_type_name")
			.push_bind(new.purpose)
			.push_unseparated("::dns_record_purpose");
	});
	builder.build().execute(db).await?;
	Ok(())
}

// ── list ─────────────────────────────────────────────────────────────────

/// The list filters.
#[derive(Debug, Clone, Default)]
pub struct ListFilter<'a> {
	pub organization_id: &'a str,
	pub status: Option<&'a str>,
	/// `ilike(domain, %q%)`, unescaped as in the TS.
	pub q: Option<&'a str>,
}

fn push_filter<'a>(builder: &mut QueryBuilder<'a, Postgres>, filter: &ListFilter<'a>) {
	builder
		.push(" WHERE deleted_at IS NULL AND organization_id = ")
		.push_bind(filter.organization_id);
	if let Some(status) = filter.status {
		builder
			.push(" AND status = ")
			.push_bind(status)
			.push("::domain_status");
	}
	if let Some(q) = filter.q {
		builder
			.push(" AND domain ILIKE ")
			.push_bind(format!("%{q}%"));
	}
}

/// `count()` under the filters.
pub async fn count_domains(db: &PgPool, filter: &ListFilter<'_>) -> sqlx::Result<i64> {
	let mut builder: QueryBuilder<Postgres> = QueryBuilder::new("SELECT count(*) FROM domain");
	push_filter(&mut builder, filter);
	builder.build_query_scalar().fetch_one(db).await
}

/// One page (`limit + 1` rows) in cursor order.
pub async fn list_domains(
	db: &PgPool,
	filter: &ListFilter<'_>,
	position: Option<&CursorPosition>,
	limit: i64,
	offset: i64,
) -> sqlx::Result<Vec<DomainRow>> {
	let mut builder: QueryBuilder<Postgres> =
		QueryBuilder::new(format!("SELECT {DOMAIN_COLUMNS} FROM domain"));
	push_filter(&mut builder, filter);
	if let Some(position) = position {
		builder
			.push(" AND (date_trunc('milliseconds', created_at), id) < (")
			.push_bind(position.created_at)
			.push("::timestamp, ")
			.push_bind(position.id.clone())
			.push(")");
	}
	builder
		.push(" ORDER BY date_trunc('milliseconds', created_at) DESC, id DESC LIMIT ")
		.push_bind(limit)
		.push(" OFFSET ")
		.push_bind(offset);
	builder.build_query_as().fetch_all(db).await
}

/// Every DNS record (deleted ones included, as the list's relation had no
/// filter) of these domains, grouped by domain.
pub async fn dns_records_of(
	db: &PgPool,
	domain_ids: &[String],
) -> sqlx::Result<HashMap<String, Vec<DnsRecordRow>>> {
	let rows: Vec<DnsRecordRow> = sqlx::query_as(&format!(
		"SELECT {DNS_RECORD_COLUMNS} FROM domain_dns_record WHERE domain_id = ANY($1)"
	))
	.bind(domain_ids)
	.fetch_all(db)
	.await?;
	let mut grouped: HashMap<String, Vec<DnsRecordRow>> = HashMap::new();
	for row in rows {
		grouped.entry(row.domain_id.clone()).or_default().push(row);
	}
	Ok(grouped)
}

/// Emails sent per domain.
pub async fn sent_counts(db: &PgPool, domain_ids: &[String]) -> sqlx::Result<HashMap<String, i64>> {
	let rows: Vec<(Option<String>, i64)> = sqlx::query_as(
		"SELECT domain_id, count(*) FROM email_log WHERE domain_id = ANY($1) GROUP BY domain_id",
	)
	.bind(domain_ids)
	.fetch_all(db)
	.await?;
	Ok(rows
		.into_iter()
		.filter_map(|(id, count)| Some((id?, count)))
		.collect())
}

/// Emails received per domain (through its mailboxes).
pub async fn received_counts(
	db: &PgPool,
	domain_ids: &[String],
) -> sqlx::Result<HashMap<String, i64>> {
	let rows: Vec<(Option<String>, i64)> = sqlx::query_as(
		"SELECT mailbox.domain_id, count(*) FROM inbound_email \
		 INNER JOIN mailbox ON inbound_email.mailbox_id = mailbox.id \
		 WHERE mailbox.domain_id = ANY($1) GROUP BY mailbox.domain_id",
	)
	.bind(domain_ids)
	.fetch_all(db)
	.await?;
	Ok(rows
		.into_iter()
		.filter_map(|(id, count)| Some((id?, count)))
		.collect())
}

// ── get ──────────────────────────────────────────────────────────────────

/// Emails logged for the domain since `day_start`.
pub async fn sent_since(
	db: &PgPool,
	domain_id: &str,
	day_start: NaiveDateTime,
) -> sqlx::Result<i64> {
	sqlx::query_scalar("SELECT count(*) FROM email_log WHERE domain_id = $1 AND created_at >= $2")
		.bind(domain_id)
		.bind(day_start)
		.fetch_one(db)
		.await
}

// ── delete ───────────────────────────────────────────────────────────────

/// Soft-deletes the domain; the number of rows updated.
pub async fn soft_delete_domain(
	db: &PgPool,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<u64> {
	let result = sqlx::query("UPDATE domain SET deleted_at = $2, updated_at = $2 WHERE id = $1")
		.bind(domain_id)
		.bind(now)
		.execute(db)
		.await?;
	Ok(result.rows_affected())
}

/// Soft-deletes every DNS record of the domain.
pub async fn soft_delete_dns_records(
	db: &PgPool,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET deleted_at = $2, updated_at = $2 WHERE domain_id = $1",
	)
	.bind(domain_id)
	.bind(now)
	.execute(db)
	.await?;
	Ok(())
}

// ── update ───────────────────────────────────────────────────────────────

/// `updateData`: only the fields that are `Some` are written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainUpdate {
	pub is_sending_email_enabled: Option<bool>,
	pub is_receiving_email_enabled: Option<bool>,
	pub is_click_tracking_enabled: Option<bool>,
	pub is_open_tracking_enabled: Option<bool>,
	pub tls: Option<String>,
	pub status: Option<&'static str>,
	pub system_verified: Option<bool>,
	pub user_verified_domain: Option<bool>,
	pub verification_failed_reason: Option<Option<String>>,
	pub is_tracking_domain: Option<bool>,
	pub smtp_provider_id: Option<Option<String>>,
}

/// `db.update(domain).set(updateData).where(id, org, deletedAt IS NULL)`.
pub async fn update_domain(
	db: &PgPool,
	domain_id: &str,
	organization_id: &str,
	update: &DomainUpdate,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	let mut builder: QueryBuilder<Postgres> = QueryBuilder::new("UPDATE domain SET updated_at = ");
	builder.push_bind(now);
	if let Some(value) = update.is_sending_email_enabled {
		builder
			.push(", is_sending_email_enabled = ")
			.push_bind(value);
	}
	if let Some(value) = update.is_receiving_email_enabled {
		builder
			.push(", is_receiving_email_enabled = ")
			.push_bind(value);
	}
	if let Some(value) = update.is_click_tracking_enabled {
		builder
			.push(", is_click_tracking_enabled = ")
			.push_bind(value);
	}
	if let Some(value) = update.is_open_tracking_enabled {
		builder
			.push(", is_open_tracking_enabled = ")
			.push_bind(value);
	}
	if let Some(value) = &update.tls {
		builder
			.push(", tls = ")
			.push_bind(value.clone())
			.push("::tls_mode");
	}
	if let Some(value) = update.status {
		builder
			.push(", status = ")
			.push_bind(value)
			.push("::domain_status");
	}
	if let Some(value) = update.system_verified {
		builder.push(", system_verified = ").push_bind(value);
	}
	if let Some(value) = update.user_verified_domain {
		builder.push(", user_verified_domain = ").push_bind(value);
	}
	if let Some(value) = &update.verification_failed_reason {
		builder
			.push(", verification_failed_reason = ")
			.push_bind(value.clone());
	}
	if let Some(value) = update.is_tracking_domain {
		builder.push(", is_tracking_domain = ").push_bind(value);
	}
	if let Some(value) = &update.smtp_provider_id {
		builder
			.push(", smtp_provider_id = ")
			.push_bind(value.clone());
	}
	builder
		.push(" WHERE id = ")
		.push_bind(domain_id)
		.push(" AND organization_id = ")
		.push_bind(organization_id)
		.push(" AND deleted_at IS NULL");
	builder.build().execute(db).await?;
	Ok(())
}

/// Sending turned off: SPF and DMARC back to pending.
pub async fn reset_sending_records(
	db: &PgPool,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = 'pending'::domain_status, verification_error = NULL, \
		 updated_at = $2 WHERE domain_id = $1 AND purpose = 'sending'::dns_record_purpose \
		 AND record_type_name IN ('SPF'::dns_record_type_name, 'DMARC'::dns_record_type_name)",
	)
	.bind(domain_id)
	.bind(now)
	.execute(db)
	.await?;
	Ok(())
}

/// Receiving (or tracking) turned off: its records back to pending.
pub async fn reset_records(
	db: &PgPool,
	domain_id: &str,
	record_type: &str,
	purpose: &str,
	now: NaiveDateTime,
) -> sqlx::Result<()> {
	sqlx::query(
		"UPDATE domain_dns_record SET status = 'pending'::domain_status, verification_error = NULL, \
		 updated_at = $4 WHERE domain_id = $1 AND record_type = $2::dns_record_type \
		 AND purpose = $3::dns_record_purpose",
	)
	.bind(domain_id)
	.bind(record_type)
	.bind(purpose)
	.bind(now)
	.execute(db)
	.await?;
	Ok(())
}

/// `ensureReloopDnsRecords`: whether the domain has a live DKIM record.
pub async fn has_live_dkim(db: &PgPool, domain_id: &str) -> sqlx::Result<bool> {
	let id: Option<String> = sqlx::query_scalar(
		"SELECT id FROM domain_dns_record WHERE domain_id = $1 \
		 AND record_type_name = 'DKIM'::dns_record_type_name AND deleted_at IS NULL LIMIT 1",
	)
	.bind(domain_id)
	.fetch_optional(db)
	.await?;
	Ok(id.is_some())
}
