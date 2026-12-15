//! `verifyDNSRecordController` (group `verify`): repair the receiving MX
//! and tracking CNAME, set statuses to verifying, run the Spamhaus DBL
//! check, try the synchronous fast path, else publish
//! `domain.dns_reverification.requested` for the workflow worker.
//!
//! Also called by `smtp_providers::delete` for every domain that falls back
//! to Reloop delivery. Keep this signature.

use std::time::Duration;

use futures_util::future::{join_all, try_join_all};
use reloop_service::{ApiError, ApiResult, billing::iso, bus::events};
use serde_json::json;

use reloop_send::ensure_sending_domain_verified::{
	DnsCheckSummary, DomainCheckFlags, StoredDnsRecord, plan_domain_dns_checks, proves_dns_control,
	summarize_dns_checks,
};

use super::{db, models::DomainStatusResponse};
use crate::{
	errors,
	shared::{
		dbl::apply_spamhaus_dbl_check,
		ensure_records::{RecordOwner, ensure_receiving_mx_record, ensure_tracking_cname_record},
		ownership::{
			is_ownership_record_value, publish_domain_transfers, transfer_domain_ownership,
		},
		rows::{self, DnsRecordRow, DomainWithRecords, now},
	},
	state::AppState,
};

/// `DOMAIN_VERIFY_WEBHOOK_EVENT.id`.
pub const DOMAIN_VERIFY_WEBHOOK_EVENT_ID: &str = "domain.verify";

/// `FAST_PATH_TIMEOUT_MS`.
const FAST_PATH_TIMEOUT: Duration = Duration::from_millis(8_000);

/// `verifyDNSRecordController({ domainId, organizationId })`.
pub async fn verify_dns_record(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<DomainStatusResponse> {
	let result = verify(state, domain_id, organization_id).await;
	if result.is_err() {
		tracing::error!("Error verifying DNS records");
	}
	result
}

async fn verify(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<DomainStatusResponse> {
	let mut domain_with_records = fetch_domain_step1(state, domain_id, organization_id).await?;

	let mut repaired = false;

	// Repair legacy receiving MX (wrong name/value) so verification and the
	// dashboard show the apex/@ → inbound.{HOST_DOMAIN} record users must add.
	let domain = &domain_with_records.domain;
	let owner = RecordOwner {
		domain_id,
		organization_id,
		user_id: &domain.user_id,
		domain: &domain.domain,
	};
	if domain.is_receiving_email_enabled {
		ensure_receiving_mx_record(&state.db, &state.config, owner)
			.await
			.map_err(ApiError::internal)?;
		repaired = true;
	}

	// Repair / create tracking CNAME for click + open tracking.
	if domain.is_click_tracking_enabled || domain.is_open_tracking_enabled {
		ensure_tracking_cname_record(
			&state.db,
			&state.config,
			owner,
			Some(&domain.tracking_subdomain),
		)
		.await
		.map_err(ApiError::internal)?;
		repaired = true;
	}

	if repaired {
		domain_with_records = fetch_domain_step1(state, domain_id, organization_id).await?;
	}

	update_status_to_verifying_step2(state, domain_id, &domain_with_records).await?;

	// Block (or lift a stale Spamhaus block) before the domain can go live.
	let (dbl, _) = apply_spamhaus_dbl_check(
		&state.db,
		&state.dbl,
		domain_id,
		&domain_with_records.domain.domain,
	)
	.await;
	tracing::info!(spamhaus_dbl = dbl.as_str(), "Spamhaus DBL check");

	// Fast path: DNS is usually already propagated when the user clicks
	// verify. Check synchronously so a correct setup returns `active`
	// in ~1-2s instead of waiting for the background worker's first
	// attempt. On any miss/timeout we fall through to the queued
	// retries below without marking the domain failed.
	if try_fast_verify(state, domain_id, organization_id, &domain_with_records).await {
		tracing::info!("Domain verification completed synchronously");
		return Ok(DomainStatusResponse {
			id: domain_id.to_string(),
			status: "active",
			event: Some(DOMAIN_VERIFY_WEBHOOK_EVENT_ID),
		});
	}

	enqueue_verification_job_step3(state, domain_id, organization_id, &domain_with_records).await?;

	tracing::info!("Domain verification started successfully");
	Ok(DomainStatusResponse {
		id: domain_id.to_string(),
		status: "verifying",
		event: Some(DOMAIN_VERIFY_WEBHOOK_EVENT_ID),
	})
}

/// `fetchDomain_step1`: the live domain of the organization with its live
/// DNS records (never the DKIM private key).
pub async fn fetch_domain_step1(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> ApiResult<DomainWithRecords> {
	tracing::info!("Fetching domain with DNS records");
	match rows::find_domain_with_records(&state.db, domain_id, organization_id).await {
		Ok(Some(found)) => Ok(found),
		Ok(None) => {
			tracing::warn!("Domain not found");
			Err(errors::domain::domain_not_found(domain_id))
		}
		Err(error) => Err(ApiError::internal(error)),
	}
}

/// Step 2's split of the records: `(checked, not checked)`, in record order.
pub fn step2_record_ids(
	records: &[DnsRecordRow],
	is_sending_enabled: bool,
	is_receiving_enabled: bool,
	is_tracking_enabled: bool,
) -> (Vec<String>, Vec<String>) {
	let mut active: Vec<String> = Vec::new();
	let mut add = |record: Option<&DnsRecordRow>| {
		if let Some(record) = record
			&& !active.contains(&record.id)
		{
			active.push(record.id.clone());
		}
	};
	let find_txt = |prefix: &str| {
		records
			.iter()
			.find(|r| r.record_type == "TXT" && r.value.starts_with(prefix))
	};

	// Ownership TXT (domain held by another org) is always checked.
	add(records
		.iter()
		.find(|r| r.record_type == "TXT" && is_ownership_record_value(&r.value)));

	// Find mandatory DKIM verification record
	add(find_txt("v=DKIM1"));

	if is_sending_enabled {
		let spf = find_txt("v=spf1");
		let dmarc = find_txt("v=DMARC1");
		if spf.is_some() && dmarc.is_some() {
			add(spf);
			add(dmarc);
		}
	}

	if is_receiving_enabled {
		add(records
			.iter()
			.find(|r| r.record_type == "MX" && r.purpose == "receiving")
			.or_else(|| {
				records
					.iter()
					.find(|r| r.record_type == "MX" && r.purpose == "sending")
			}));
	}

	if is_tracking_enabled {
		add(records.iter().find(|r| r.record_type == "CNAME"));
	}

	let inactive = records
		.iter()
		.map(|r| r.id.clone())
		.filter(|id| !active.contains(id))
		.collect();
	(active, inactive)
}

/// `updateStatusToVerifying_step2`.
async fn update_status_to_verifying_step2(
	state: &AppState,
	domain_id: &str,
	domain: &DomainWithRecords,
) -> ApiResult<()> {
	tracing::info!("Updating domain status to verifying");
	db::set_domain_verifying(&state.db, domain_id)
		.await
		.map_err(ApiError::internal)?;

	tracing::info!("Updating active DNS records status to verifying, and inactive to pending");
	let row = &domain.domain;
	let (active, inactive) = step2_record_ids(
		&domain.dns_records,
		row.is_sending_email_enabled,
		row.is_receiving_email_enabled,
		row.is_click_tracking_enabled || row.is_open_tracking_enabled,
	);

	if !active.is_empty() {
		db::set_records_verifying(&state.db, domain_id, &active)
			.await
			.map_err(ApiError::internal)?;
	}
	if !inactive.is_empty() {
		db::set_records_pending(&state.db, domain_id, &inactive)
			.await
			.map_err(ApiError::internal)?;
	}
	Ok(())
}

/// `enqueueVerificationJob_step3`: publish the re-verification request; on
/// failure restore the statuses read before step 2 and fail.
async fn enqueue_verification_job_step3(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	previous: &DomainWithRecords,
) -> ApiResult<()> {
	let domain_name = &previous.domain.domain;
	let published = state
		.bus
		.publish(
			events::DOMAIN_DNS_REVERIFICATION_REQUESTED,
			&json!({
				"domainId": domain_id,
				"organizationId": organization_id,
				"domain": domain_name,
				"triggeredAt": iso(now()),
			}),
		)
		.await;

	let Err(error) = published else {
		tracing::info!("Published domain verification request via NATS");
		return Ok(());
	};

	tracing::error!("Failed to publish domain verification request");
	db::restore_domain_status(
		&state.db,
		domain_id,
		&previous.domain.status,
		previous.domain.user_verified_domain,
	)
	.await
	.map_err(ApiError::internal)?;

	try_join_all(
		previous
			.dns_records
			.iter()
			.map(|record| db::restore_record_status(&state.db, &record.id, &record.status)),
	)
	.await
	.map_err(ApiError::internal)?;

	Err(errors::domain::verification_failed(
		domain_name,
		&error.to_string(),
	))
}

/// `tryFastVerify`: the background worker's record plan, run inline under an
/// overall timeout so the API never hangs on slow resolvers. Only the
/// all-pass case writes to the DB (active + `domain.verified`). Any
/// mismatch, error or timeout returns false and the caller falls through to
/// the queued retries, leaving the domain in `verifying`.
///
/// As with the TS `Promise.race`, the check is not cancelled at the timeout:
/// it runs on as a task and may still mark the domain active.
async fn try_fast_verify(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	domain: &DomainWithRecords,
) -> bool {
	let domain_name = domain.domain.domain.clone();
	let task = tokio::spawn(fast_verify(
		state.clone(),
		domain_id.to_string(),
		organization_id.to_string(),
		domain.clone(),
	));
	match tokio::time::timeout(FAST_PATH_TIMEOUT, task).await {
		Ok(Ok(Ok(verified))) => verified,
		Ok(Ok(Err(error))) => {
			tracing::warn!("Fast-path verification skipped for {domain_name}: {error}");
			false
		}
		Ok(Err(error)) => {
			tracing::warn!("Fast-path verification skipped for {domain_name}: {error}");
			false
		}
		Err(_) => false,
	}
}

async fn fast_verify(
	state: AppState,
	domain_id: String,
	organization_id: String,
	domain: DomainWithRecords,
) -> anyhow::Result<bool> {
	let row = &domain.domain;
	let records: Vec<StoredDnsRecord> = domain.dns_records.iter().map(stored_record).collect();
	let (missing_config, checks) = plan_domain_dns_checks(
		&records,
		&DomainCheckFlags {
			is_sending_email_enabled: row.is_sending_email_enabled,
			is_receiving_email_enabled: row.is_receiving_email_enabled,
			is_click_tracking_enabled: row.is_click_tracking_enabled,
			is_open_tracking_enabled: row.is_open_tracking_enabled,
			uses_external_relay: row.smtp_provider_id.is_some(),
		},
	);

	if !missing_config.is_empty() {
		return Ok(false);
	}

	let outcomes = join_all(checks.iter().map(|check| check.run(&state.dns))).await;
	let results: Vec<(&str, _)> = checks
		.iter()
		.zip(&outcomes)
		.map(|(check, outcome)| (check.label.as_str(), *outcome))
		.collect();

	if summarize_dns_checks(&missing_config, &results) != DnsCheckSummary::Ok {
		return Ok(false);
	}

	let tracking_enabled = row.is_click_tracking_enabled || row.is_open_tracking_enabled;
	let was_already_verified = row.system_verified;

	// Proven DNS control: the domain now belongs to this org only.
	if proves_dns_control(&results) {
		let transferred =
			transfer_domain_ownership(&state.db, &domain_id, &organization_id, &row.domain).await?;
		publish_domain_transfers(&state.bus, &transferred).await?;
	}

	let verified_at = now();
	tokio::try_join!(
		db::mark_domain_active(&state.db, &domain_id, tracking_enabled, verified_at),
		try_join_all(
			checks
				.iter()
				.map(|check| db::mark_record_active(&state.db, &check.id))
		),
	)?;

	if !was_already_verified {
		state
			.bus
			.publish(
				events::DOMAIN_VERIFIED,
				&json!({
					"domainId": domain_id,
					"domain": row.domain,
					"organizationId": organization_id,
				}),
			)
			.await?;
	}

	Ok(true)
}

/// The columns `planDomainDnsChecks` reads from a stored record.
fn stored_record(record: &DnsRecordRow) -> StoredDnsRecord {
	StoredDnsRecord {
		id: record.id.clone(),
		record_type: record.record_type.clone(),
		value: record.value.clone(),
		fqdn: record.fqdn.clone(),
		priority: record.priority,
		purpose: record.purpose.clone(),
		status: record.status.clone(),
	}
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDateTime;

	use super::*;
	use crate::{shared::ownership::generate_ownership_value, test_support::with_db};

	fn record(id: &str, record_type: &str, value: &str, purpose: &str) -> DnsRecordRow {
		DnsRecordRow {
			id: id.into(),
			domain_id: "domain_1".into(),
			organization_id: "org".into(),
			user_id: "user".into(),
			record_type: record_type.into(),
			name: "@".into(),
			status: "pending".into(),
			value: value.into(),
			ttl: "Auto".into(),
			priority: Some(10),
			record_type_name: "SPF".into(),
			purpose: purpose.into(),
			domain: "example.com".into(),
			fqdn: "example.com".into(),
			verification_error: None,
			deleted_at: None,
			created_at: NaiveDateTime::default(),
			updated_at: NaiveDateTime::default(),
		}
	}

	#[test]
	fn step2_checks_only_records_for_enabled_features() {
		let records = vec![
			record("own", "TXT", &generate_ownership_value(), "sending"),
			record("dkim", "TXT", "v=DKIM1; p=x", "sending"),
			record("spf", "TXT", "v=spf1 -all", "sending"),
			record("dmarc", "TXT", "v=DMARC1; p=none", "sending"),
			record("mx-s", "MX", "feedback.reloop.sh", "sending"),
			record("mx-r", "MX", "inbound.reloop.sh", "receiving"),
			record("cname", "CNAME", "link.reloop.sh", "tracking"),
		];
		let (active, inactive) = step2_record_ids(&records, true, true, false);
		assert_eq!(active, ["own", "dkim", "spf", "dmarc", "mx-r"]);
		assert_eq!(inactive, ["mx-s", "cname"]);

		let (active, inactive) = step2_record_ids(&records, false, false, true);
		assert_eq!(active, ["own", "dkim", "cname"]);
		assert_eq!(inactive, ["spf", "dmarc", "mx-s", "mx-r"]);

		// SPF without DMARC: neither is checked.
		let (active, _) = step2_record_ids(&records[1..3], true, false, false);
		assert_eq!(active, ["dkim"]);
	}

	#[tokio::test]
	async fn unknown_domain_is_404() {
		with_db(|fx| async move {
			let (org, _) = fx.new_org_with_owner("v").await;
			let error = verify_dns_record(&fx.state, "domain_missing", &org)
				.await
				.unwrap_err();
			assert_eq!(error.status.as_u16(), 404);
			assert_eq!(error.body.message, "Domain not found");
		})
		.await;
	}
}
