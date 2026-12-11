//! One `verify-domain` job (`handlers/domain-verification.handler.ts`):
//! check the DNS records the domain's settings require, record each
//! record's status, and move the domain to `active` (publishing
//! `domain.verified` on a real transition) or, on the last attempt,
//! `failed`.

use std::sync::Arc;

use reloop_service::bus::Bus;
use serde::Serialize;
use sqlx::PgPool;

use super::{
	dbl::{self, DblOutcome},
	dns::{DnsVerifier, Outcome, count_spf_records, duplicate_spf_reason},
	store::{self, DnsRecord},
};
use crate::webhooks::subscribers::subjects;

const DNS_FIX_GUIDANCE: &str = "Update the failing DNS records at your DNS provider, wait for propagation, then retry verification from the dashboard.";

/// `OWNERSHIP_VALUE_PREFIX` (`@reloop/db/domain-ownership`).
pub const OWNERSHIP_VALUE_PREFIX: &str = "reloop-verification=";

/// `isOwnershipRecordValue`.
pub fn is_ownership_record_value(value: &str) -> bool {
	value.starts_with(OWNERSHIP_VALUE_PREFIX)
}

/// What the handler needs.
#[derive(Clone)]
pub struct VerifyDeps {
	pub db: PgPool,
	pub bus: Bus,
	pub dns: Arc<DnsVerifier>,
	/// `DNSBL_RESOLVERS` or the system resolver, for the Spamhaus DBL.
	pub dnsbl: reloop_dns::DnsResolver,
	/// `dbl.spamhaus.org` or the DQS zone.
	pub dbl_zone: String,
	pub production: bool,
}

/// What a run did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
	DomainNotFound,
	/// A record the settings require is not configured at all.
	MissingRecord(String),
	Verified {
		/// False on a re-check of an already verified domain.
		transitioned: bool,
		removed_from_other_orgs: usize,
	},
	/// Checks failed on the last attempt.
	Failed(String),
}

/// Checks failed and attempts remain: BullMQ retries on `domain-verify`.
#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
	#[error("Domain verification failed for {domain}")]
	Retry { domain: String, why: String },
	#[error("database error: {0}")]
	Db(#[from] sqlx::Error),
}

/// `buildFailureReason`.
pub fn build_failure_reason(checks: &[(&str, bool)]) -> String {
	let failed: Vec<&str> = checks
		.iter()
		.filter(|(_, ok)| !ok)
		.map(|(name, _)| *name)
		.collect();
	match failed.as_slice() {
		[] => "One or more DNS records could not be verified".into(),
		[one] => format!("Your {one} record is missing or incorrect"),
		[rest @ .., last] => format!(
			"Your {}, and {last} records are missing or incorrect",
			rest.join(", ")
		),
	}
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DomainEventPayload<'a> {
	domain_id: &'a str,
	domain: &'a str,
	organization_id: &'a str,
}

fn first(records: &[DnsRecord], test: impl Fn(&DnsRecord) -> bool) -> Option<&DnsRecord> {
	records.iter().find(|r| test(r))
}

/// `processDomainVerification`. `first_attempt` runs the DBL check (once
/// per verify run: retries are frequent and the listing won't change).
pub async fn process(
	deps: &VerifyDeps,
	domain_id: &str,
	organization_id: &str,
	first_attempt: bool,
	is_last_attempt: bool,
) -> Result<VerifyOutcome, VerifyError> {
	let Some((domain, records)) =
		store::domain_with_records(&deps.db, domain_id, organization_id).await?
	else {
		tracing::error!(domain_id, "domain not found for verification");
		return Ok(VerifyOutcome::DomainNotFound);
	};
	let domain_name = domain.domain.as_str();

	if first_attempt {
		let lookup = dbl::lookup(&deps.dnsbl, &deps.dbl_zone, domain_name, deps.production).await;
		let outcome = dbl::apply(&deps.db, domain_id, &lookup).await;
		if outcome != DblOutcome::Unchanged {
			tracing::info!(
				domain_id,
				outcome = outcome.as_str(),
				"Spamhaus DBL check changed sending block"
			);
		}
	}
	let was_already_verified = domain.system_verified;

	// Bring-your-own SMTP: the provider owns SPF/DKIM/DMARC.
	let uses_relay = domain.uses_relay;
	let is_txt =
		|r: &DnsRecord, prefix: &str| r.record_type == "TXT" && r.value.starts_with(prefix);

	let dkim = (!uses_relay)
		.then(|| first(&records, |r| is_txt(r, "v=DKIM1")))
		.flatten();
	if dkim.is_none() && !uses_relay {
		store::mark_domain_failed(&deps.db, domain_id, "Missing mandatory DKIM record").await?;
		return Ok(VerifyOutcome::MissingRecord("DKIM".into()));
	}

	let sending = domain.sending_enabled && !uses_relay;
	let spf = sending
		.then(|| first(&records, |r| is_txt(r, "v=spf1")))
		.flatten();
	let dmarc = sending
		.then(|| first(&records, |r| is_txt(r, "v=DMARC1")))
		.flatten();
	if sending && (spf.is_none() || dmarc.is_none()) {
		let missing = [(spf.is_none(), "SPF"), (dmarc.is_none(), "DMARC")]
			.into_iter()
			.filter(|(m, _)| *m)
			.map(|(_, name)| name)
			.collect::<Vec<_>>()
			.join(", ");
		store::mark_domain_failed(
			&deps.db,
			domain_id,
			&format!("Missing required records when sending is enabled: {missing}"),
		)
		.await?;
		return Ok(VerifyOutcome::MissingRecord(missing));
	}

	let receiving = domain.receiving_enabled;
	let is_mx = |r: &DnsRecord, purpose: &str| {
		r.record_type == "MX" && r.purpose.as_deref() == Some(purpose)
	};
	let mx = receiving
		.then(|| {
			first(&records, |r| is_mx(r, "receiving"))
				.or_else(|| first(&records, |r| is_mx(r, "sending")))
		})
		.flatten();
	if receiving && mx.is_none() {
		store::mark_domain_failed(
			&deps.db,
			domain_id,
			"Missing receiving MX record when receiving is enabled",
		)
		.await?;
		return Ok(VerifyOutcome::MissingRecord("receiving MX".into()));
	}

	let tracking = domain.tracking_enabled;
	let cname = tracking
		.then(|| first(&records, |r| r.record_type == "CNAME"))
		.flatten();
	if tracking && cname.is_none() {
		store::mark_domain_failed(
			&deps.db,
			domain_id,
			"Missing CNAME record when tracking is enabled",
		)
		.await?;
		return Ok(VerifyOutcome::MissingRecord("CNAME".into()));
	}

	// Domain held by another org: its ownership TXT must verify too.
	let ownership = first(&records, |r| {
		r.record_type == "TXT" && is_ownership_record_value(&r.value)
	});

	let dns = deps.dns.as_ref();
	let (ownership_r, dkim_r, spf_r, dmarc_r, mx_r, cname_r) = tokio::join!(
		check(dns, ownership, Kind::Ownership),
		check(dns, dkim, Kind::Dkim),
		check(dns, spf, Kind::Spf),
		check(dns, dmarc, Kind::Dmarc),
		check(dns, mx, Kind::Mx),
		check(dns, cname, Kind::Cname),
	);
	let ok = |result: &Option<(String, bool)>| result.as_ref().is_none_or(|(_, ok)| *ok);
	let (ownership_ok, dkim_ok, spf_ok, dmarc_ok, mx_ok, cname_ok) = (
		ok(&ownership_r),
		ok(&dkim_r),
		ok(&spf_r),
		ok(&dmarc_r),
		ok(&mx_r),
		ok(&cname_r),
	);
	tracing::info!(
		domain_id,
		ownership_ok,
		dkim_ok,
		spf_ok,
		dmarc_ok,
		mx_ok,
		cname_ok,
		"DNS verification results"
	);

	// Record statuses: a failure is only recorded on the last attempt.
	let checked: Vec<(String, bool)> = [ownership_r, dkim_r, spf_r, dmarc_r, mx_r, cname_r]
		.into_iter()
		.flatten()
		.collect();
	let active: Vec<String> = checked
		.iter()
		.filter(|(_, ok)| *ok)
		.map(|(id, _)| id.clone())
		.collect();
	let failed: Vec<String> = if is_last_attempt {
		checked
			.iter()
			.filter(|(_, ok)| !ok)
			.map(|(id, _)| id.clone())
			.collect()
	} else {
		Vec::new()
	};
	let inactive: Vec<String> = records
		.iter()
		.filter(|r| !checked.iter().any(|(id, _)| *id == r.id))
		.map(|r| r.id.clone())
		.collect();
	store::update_record_statuses(&deps.db, &active, &failed, &inactive).await?;

	let all_passed = ownership_ok && dkim_ok && spf_ok && dmarc_ok && mx_ok && cname_ok;
	let mut failure_reason = build_failure_reason(&[
		("ownership TXT", ownership_ok),
		("DKIM", dkim_ok),
		("SPF", spf_ok),
		("DMARC", dmarc_ok),
		("MX", mx_ok),
		("CNAME", cname_ok),
	]);
	// When SPF fails, say exactly why if the domain publishes duplicates.
	if !spf_ok
		&& !deps.dns.is_local(domain_name)
		&& let Some(txt) = deps.dns.public_txt_flat(domain_name).await
	{
		let count = count_spf_records(&txt);
		if count > 1 {
			failure_reason = duplicate_spf_reason(count);
		}
	}

	if all_passed {
		// Proven DNS control (per-row DKIM key or ownership token): the
		// domain now belongs to this organization only.
		let mut removed = 0;
		if ownership.is_some() || dkim.is_some() {
			let transferred =
				store::transfer_domain_ownership(&deps.db, domain_id, organization_id, domain_name)
					.await?;
			removed = transferred.len();
			for row in &transferred {
				publish(
					&deps.bus,
					subjects::DOMAIN_DELETED,
					&row.domain_id,
					&row.domain,
					&row.organization_id,
				)
				.await;
			}
			if removed > 0 {
				tracing::info!(
					domain_id,
					removed,
					"ownership proven: domain removed from other organizations"
				);
			}
		}
		store::mark_domain_verified(&deps.db, domain_id, cname_ok && tracking).await?;
		// Only a real transition notifies: re-checks of a verified domain
		// must not re-send the "domain verified" email or re-fire webhooks.
		if !was_already_verified {
			publish(
				&deps.bus,
				subjects::DOMAIN_VERIFIED,
				domain_id,
				domain_name,
				organization_id,
			)
			.await;
			tracing::info!(domain_id, previous_status = %domain.status, "domain verified (state transition)");
		}
		return Ok(VerifyOutcome::Verified {
			transitioned: !was_already_verified,
			removed_from_other_orgs: removed,
		});
	}

	tracing::warn!(
		domain_id,
		"domain verification failed: one or more DNS records did not match"
	);
	if is_last_attempt {
		// Only write when the outcome changed; still clear system_verified
		// when the domain was verified before.
		let already_failed = domain.status == "failed"
			&& !was_already_verified
			&& domain.verification_failed_reason.as_deref() == Some(failure_reason.as_str());
		if !already_failed {
			store::mark_domain_failed_final(&deps.db, domain_id, &failure_reason).await?;
		}
		tracing::info!(
			domain_id,
			fix = DNS_FIX_GUIDANCE,
			"domain verification failed (final attempt)"
		);
		return Ok(VerifyOutcome::Failed(failure_reason));
	}
	Err(VerifyError::Retry {
		domain: domain_name.to_string(),
		why: failure_reason,
	})
}

/// Checks one record; `None` when the record is not required.
async fn check(
	dns: &DnsVerifier,
	record: Option<&DnsRecord>,
	kind: Kind,
) -> Option<(String, bool)> {
	let record = record?;
	let outcome = match kind {
		Kind::Ownership => dns.check_ownership(&record.fqdn, &record.value).await,
		Kind::Dkim => dns.check_dkim(&record.fqdn, &record.value).await,
		Kind::Spf => dns.check_spf(&record.fqdn, &record.value).await,
		Kind::Dmarc => dns.check_dmarc(&record.fqdn, &record.value).await,
		Kind::Mx => {
			dns.check_mx(&record.fqdn, &record.value, record.priority.unwrap_or(10))
				.await
		}
		Kind::Cname => dns.check_cname(&record.fqdn, &record.value).await,
	};
	Some((record.id.clone(), outcome == Outcome::Match))
}

#[derive(Clone, Copy)]
enum Kind {
	Ownership,
	Dkim,
	Spf,
	Dmarc,
	Mx,
	Cname,
}

/// Best effort, like the TS `bus.publish` (which logs failures).
async fn publish(bus: &Bus, subject: &str, domain_id: &str, domain: &str, organization_id: &str) {
	let payload = DomainEventPayload {
		domain_id,
		domain,
		organization_id,
	};
	if let Err(error) = bus.publish(subject, &payload).await {
		tracing::error!(
			subject,
			domain_id,
			error = format!("{error:#}"),
			"failed to publish domain event"
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn failure_reasons_like_typescript() {
		assert_eq!(
			build_failure_reason(&[("DKIM", true), ("SPF", true)]),
			"One or more DNS records could not be verified"
		);
		assert_eq!(
			build_failure_reason(&[("DKIM", false), ("SPF", true)]),
			"Your DKIM record is missing or incorrect"
		);
		assert_eq!(
			build_failure_reason(&[("DKIM", false), ("SPF", false)]),
			"Your DKIM, and SPF records are missing or incorrect"
		);
		assert_eq!(
			build_failure_reason(&[("ownership TXT", false), ("DKIM", false), ("MX", false)]),
			"Your ownership TXT, DKIM, and MX records are missing or incorrect"
		);
		assert!(is_ownership_record_value("reloop-verification=ab"));
		assert!(!is_ownership_record_value("v=spf1"));
	}
}
