//! Ports of `src/utils/ensure-tracking-cname.ts` and
//! `src/utils/ensure-receiving-mx.ts`: create the record when missing
//! (legacy domains) and repair a mismatched name/value in place, so
//! verification and the dashboard show the record users must add. Extra
//! rows are soft-deleted.

use sqlx::PgPool;

use crate::{
	config::{Config, constants::DEFAULT_TRACKING_SUBDOMAIN},
	shared::{
		dns_record_generator::{
			GeneratedRecord, generate_receiving_mx_record_for_domain,
			generate_tracking_cname_record,
		},
		domain_formatter::{get_custom_return_path_sub_string, get_domain_host},
		rows::{new_dns_record_id, now},
	},
};

/// Which domain the record belongs to.
#[derive(Debug, Clone, Copy)]
pub struct RecordOwner<'a> {
	pub domain_id: &'a str,
	pub organization_id: &'a str,
	pub user_id: &'a str,
	/// The domain name.
	pub domain: &'a str,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ExistingRecord {
	id: String,
	name: String,
	fqdn: String,
	value: String,
	priority: Option<i32>,
}

/// `value.toLowerCase().replace(/\.$/, "")`.
fn normalize_target(value: &str) -> String {
	let lower = value.to_lowercase();
	lower.strip_suffix('.').map(str::to_string).unwrap_or(lower)
}

async fn existing(
	db: &PgPool,
	domain_id: &str,
	record_type: &str,
	purpose: &str,
) -> sqlx::Result<Vec<ExistingRecord>> {
	sqlx::query_as(
		"SELECT id, name, fqdn, value, priority FROM domain_dns_record \
		 WHERE domain_id = $1 AND record_type = $2::dns_record_type \
		 AND purpose = $3::dns_record_purpose AND deleted_at IS NULL",
	)
	.bind(domain_id)
	.bind(record_type)
	.bind(purpose)
	.fetch_all(db)
	.await
}

async fn soft_delete(db: &PgPool, ids: &[String]) -> sqlx::Result<()> {
	if ids.is_empty() {
		return Ok(());
	}
	let at = now();
	sqlx::query("UPDATE domain_dns_record SET deleted_at = $2, updated_at = $2 WHERE id = ANY($1)")
		.bind(ids)
		.bind(at)
		.execute(db)
		.await?;
	Ok(())
}

/// The shared body of both `ensure*Record` functions.
async fn ensure(
	db: &PgPool,
	owner: RecordOwner<'_>,
	expected: &GeneratedRecord,
	record_type_name: &str,
	purpose: &str,
	compare_priority: bool,
) -> sqlx::Result<()> {
	let rows = existing(db, owner.domain_id, expected.record_type, purpose).await?;
	let is_correct = |r: &ExistingRecord| {
		r.name == expected.name
			&& r.fqdn == expected.fqdn
			&& normalize_target(&r.value) == normalize_target(&expected.value)
			&& (!compare_priority || r.priority.unwrap_or(0) == expected.priority.unwrap_or(0))
	};

	if let Some(found) = rows.iter().find(|r| is_correct(r)) {
		let extras: Vec<String> = rows
			.iter()
			.filter(|r| r.id != found.id)
			.map(|r| r.id.clone())
			.collect();
		return soft_delete(db, &extras).await;
	}

	if let Some((primary, rest)) = rows.split_first() {
		let at = now();
		sqlx::query(
			"UPDATE domain_dns_record SET name = $2, fqdn = $3, value = $4, ttl = $5, \
			 priority = $6, status = 'pending', verification_error = NULL, updated_at = $7 \
			 WHERE id = $1",
		)
		.bind(&primary.id)
		.bind(&expected.name)
		.bind(&expected.fqdn)
		.bind(&expected.value)
		.bind(&expected.ttl)
		.bind(expected.priority)
		.bind(at)
		.execute(db)
		.await?;
		let rest: Vec<String> = rest.iter().map(|r| r.id.clone()).collect();
		return soft_delete(db, &rest).await;
	}

	let at = now();
	sqlx::query(
		"INSERT INTO domain_dns_record (id, domain_id, organization_id, user_id, domain, \
		 record_type, name, fqdn, value, ttl, priority, record_type_name, purpose, status, \
		 created_at, updated_at) \
		 VALUES ($1, $2, $3, $4, $5, $6::dns_record_type, $7, $8, $9, $10, $11, \
		 $12::dns_record_type_name, $13::dns_record_purpose, 'pending', $14, $14)",
	)
	.bind(new_dns_record_id())
	.bind(owner.domain_id)
	.bind(owner.organization_id)
	.bind(owner.user_id)
	.bind(owner.domain)
	.bind(expected.record_type)
	.bind(&expected.name)
	.bind(&expected.fqdn)
	.bind(&expected.value)
	.bind(&expected.ttl)
	.bind(expected.priority)
	.bind(record_type_name)
	.bind(purpose)
	.bind(at)
	.execute(db)
	.await?;
	Ok(())
}

/// The tracking CNAME the domain must publish:
/// `{trackingSubdomain}[.sub]` → TRACKING_DOMAIN.
pub fn expected_tracking_cname(
	config: &Config,
	domain: &str,
	tracking_subdomain: Option<&str>,
) -> GeneratedRecord {
	let tracking_subdomain = tracking_subdomain.unwrap_or(DEFAULT_TRACKING_SUBDOMAIN);
	generate_tracking_cname_record(
		config,
		&get_custom_return_path_sub_string(domain, tracking_subdomain),
		&get_domain_host(domain),
	)
}

/// `ensureTrackingCnameRecord`: `tracking_subdomain` defaults to `link`.
/// The priority is not compared and is written as null.
pub async fn ensure_tracking_cname_record(
	db: &PgPool,
	config: &Config,
	owner: RecordOwner<'_>,
	tracking_subdomain: Option<&str>,
) -> sqlx::Result<()> {
	let mut expected = expected_tracking_cname(config, owner.domain, tracking_subdomain);
	expected.priority = None;
	ensure(db, owner, &expected, "CNAME", "tracking", false).await
}

/// `ensureReceivingMxRecord`: the receiving MX on the customer domain (apex
/// `@` or product subdomain) pointing at `inbound.{HOST_DOMAIN}`.
pub async fn ensure_receiving_mx_record(
	db: &PgPool,
	config: &Config,
	owner: RecordOwner<'_>,
) -> sqlx::Result<()> {
	let expected = generate_receiving_mx_record_for_domain(config, owner.domain, None);
	ensure(db, owner, &expected, "MX", "receiving", true).await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn expected_records() {
		let config = Config::for_tests();
		let cname = expected_tracking_cname(&config, "send.example.com", None);
		assert_eq!(cname.name, "link.send");
		assert_eq!(cname.fqdn, "link.send.example.com");
		assert_eq!(cname.value, "link.reloop.sh");
		assert_eq!(normalize_target("Link.Reloop.SH."), "link.reloop.sh");
	}
}
