//! `@reloop/db/ensure-sending-domain-verified` (`ensureSendingDomainVerified`,
//! `planDomainDnsChecks`, `provesDnsControl`, `summarizeDnsChecks`,
//! `dnsFailureReason`, `blockedDetail`, ...): the live DNS check before a
//! send. Shared with the domain service (verify-dns, log-incoming).
//!
//! The record checks (`@reloop/dns/verify-records`, `is-local`, the shared
//! `resolver`) are `reloop_dns::verify::DnsVerifier`; ownership is
//! [`crate::domain_ownership`].

use std::sync::OnceLock;

use futures_util::future::join_all;
pub use reloop_dns::verify::{DnsVerifier, Outcome};
use reloop_dns::verify::{count_spf_records, duplicate_spf_reason};
use sqlx::{FromRow, PgPool};

use crate::domain_ownership::{is_ownership_record_value, transfer_domain_ownership};

/// The process-wide verifier (`@reloop/dns`'s module-level resolvers, with
/// their zone nameserver cache). `production` (`NODE_ENV=production`)
/// disables the `isLocal` shortcut; the first caller's value wins.
pub fn shared_verifier(production: bool) -> &'static DnsVerifier {
	static VERIFIER: OnceLock<DnsVerifier> = OnceLock::new();
	VERIFIER.get_or_init(|| DnsVerifier::from_env(production))
}

/// `StoredDnsRecord` (plus the stored `status`, which the verify step reads).
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct StoredDnsRecord {
	pub id: String,
	/// `dns_record_type` as text.
	pub record_type: String,
	pub value: String,
	pub fqdn: String,
	pub priority: Option<i32>,
	/// `dns_record_purpose` as text.
	pub purpose: String,
	/// `domain_status` as text.
	pub status: String,
}

/// `DomainCheckFlags`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DomainCheckFlags {
	pub is_sending_email_enabled: bool,
	pub is_receiving_email_enabled: bool,
	pub is_click_tracking_enabled: bool,
	pub is_open_tracking_enabled: bool,
	/// Mail is relayed through a bring-your-own SMTP provider, which owns the
	/// domain's SPF/DKIM/DMARC, so no Reloop sending DNS is required. KumoMTA
	/// only adds Reloop's DKIM signature when that record is already verified.
	pub uses_external_relay: bool,
}

/// `PlannedDnsCheck["label"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckLabel {
	Ownership,
	Dkim,
	Spf,
	Dmarc,
	Mx,
	Cname,
}

impl CheckLabel {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Ownership => "OWNERSHIP",
			Self::Dkim => "DKIM",
			Self::Spf => "SPF",
			Self::Dmarc => "DMARC",
			Self::Mx => "MX",
			Self::Cname => "CNAME",
		}
	}
}

/// `PlannedDnsCheck`: `run` is [`PlannedDnsCheck::run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedDnsCheck {
	pub id: String,
	pub label: CheckLabel,
	pub fqdn: String,
	pub value: String,
	/// MX only: `priority ?? 10`.
	pub priority: i32,
}

impl PlannedDnsCheck {
	fn new(record: &StoredDnsRecord, label: CheckLabel) -> Self {
		Self {
			id: record.id.clone(),
			label,
			fqdn: record.fqdn.clone(),
			value: record.value.clone(),
			priority: record.priority.unwrap_or(10),
		}
	}

	/// `check.run()`.
	pub async fn run(&self, verifier: &DnsVerifier) -> Outcome {
		match self.label {
			CheckLabel::Ownership => verifier.check_ownership(&self.fqdn, &self.value).await,
			CheckLabel::Dkim => verifier.check_dkim(&self.fqdn, &self.value).await,
			CheckLabel::Spf => verifier.check_spf(&self.fqdn, &self.value).await,
			CheckLabel::Dmarc => verifier.check_dmarc(&self.fqdn, &self.value).await,
			CheckLabel::Mx => {
				verifier
					.check_mx(&self.fqdn, &self.value, self.priority)
					.await
			}
			CheckLabel::Cname => verifier.check_cname(&self.fqdn, &self.value).await,
		}
	}
}

/// `planDomainDnsChecks`: the records the domain must still publish for its
/// enabled features, as `(missingConfig, checks)`.
///
/// An ownership TXT (added when the domain already existed in another org)
/// is always required, relay or not. Sending always requires DKIM, SPF and
/// DMARC, except through a customer's own SMTP relay, which needs none of
/// them. Receiving adds MX. Click or open tracking adds the tracking CNAME.
pub fn plan_domain_dns_checks(
	records: &[StoredDnsRecord],
	flags: &DomainCheckFlags,
) -> (Vec<String>, Vec<PlannedDnsCheck>) {
	let mut missing_config: Vec<String> = Vec::new();
	let mut checks: Vec<PlannedDnsCheck> = Vec::new();
	let txt_starting = |prefix: &str| {
		records
			.iter()
			.find(|r| r.record_type == "TXT" && r.value.starts_with(prefix))
	};

	if let Some(ownership) = records
		.iter()
		.find(|r| r.record_type == "TXT" && is_ownership_record_value(&r.value))
	{
		checks.push(PlannedDnsCheck::new(ownership, CheckLabel::Ownership));
	}

	// Relay provider signs; Reloop DKIM is optional (see dkim-key).
	if !flags.uses_external_relay {
		match txt_starting("v=DKIM1") {
			None => missing_config.push("DKIM".into()),
			Some(dkim) => checks.push(PlannedDnsCheck::new(dkim, CheckLabel::Dkim)),
		}
	}

	if flags.is_sending_email_enabled && !flags.uses_external_relay {
		let spf = txt_starting("v=spf1");
		let dmarc = txt_starting("v=DMARC1");
		match spf {
			None => missing_config.push("SPF".into()),
			Some(spf) => checks.push(PlannedDnsCheck::new(spf, CheckLabel::Spf)),
		}
		match dmarc {
			None => missing_config.push("DMARC".into()),
			Some(dmarc) => checks.push(PlannedDnsCheck::new(dmarc, CheckLabel::Dmarc)),
		}
	}

	if flags.is_receiving_email_enabled {
		let mx = records
			.iter()
			.find(|r| r.record_type == "MX" && r.purpose == "receiving")
			.or_else(|| {
				records
					.iter()
					.find(|r| r.record_type == "MX" && r.purpose == "sending")
			});
		match mx {
			None => missing_config.push("MX".into()),
			Some(mx) => checks.push(PlannedDnsCheck::new(mx, CheckLabel::Mx)),
		}
	}

	if flags.is_click_tracking_enabled || flags.is_open_tracking_enabled {
		match records.iter().find(|r| r.record_type == "CNAME") {
			None => missing_config.push("CNAME".into()),
			Some(cname) => checks.push(PlannedDnsCheck::new(cname, CheckLabel::Cname)),
		}
	}

	(missing_config, checks)
}

/// `provesDnsControl`: only DKIM (a per-row key) and the ownership TXT (a
/// per-row token) count; SPF, DMARC, MX and CNAME values are identical for
/// every org, so another org's records would pass them too.
pub fn proves_dns_control(results: &[(&str, Outcome)]) -> bool {
	results.iter().any(|(label, outcome)| {
		matches!(*label, "DKIM" | "OWNERSHIP") && *outcome == Outcome::Match
	})
}

/// `DnsCheckSummary` (`transient` is implied by the variant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnsCheckSummary {
	Ok,
	Unverified {
		missing: Vec<String>,
		reason: String,
	},
	LookupFailed {
		missing: Vec<String>,
	},
}

/// `summarizeDnsChecks`: missing or mismatched records fail closed; a
/// resolver failure alone is transient.
pub fn summarize_dns_checks(
	missing_config: &[String],
	results: &[(&str, Outcome)],
) -> DnsCheckSummary {
	let labels = |wanted: Outcome| {
		results
			.iter()
			.filter(|(_, outcome)| *outcome == wanted)
			.map(|(label, _)| label.to_string())
			.collect::<Vec<_>>()
	};
	let mismatched = labels(Outcome::Mismatch);
	let lookup_failed = labels(Outcome::LookupFailed);
	let missing: Vec<String> = missing_config.iter().cloned().chain(mismatched).collect();

	if !missing.is_empty() {
		let reason = dns_failure_reason(&missing);
		return DnsCheckSummary::Unverified { missing, reason };
	}
	if !lookup_failed.is_empty() {
		return DnsCheckSummary::LookupFailed {
			missing: lookup_failed,
		};
	}
	DnsCheckSummary::Ok
}

/// `SendingDomainDnsResult`: why a domain may not send right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendingDomainDnsResult {
	/// `{ ok: true }`.
	Ok,
	NotFound,
	Suspended,
	/// Admin block; `message` is the admin's note.
	Blocked {
		message: Option<String>,
	},
	SendingDisabled,
	/// A definitive mismatch (the domain is marked unverified).
	Unverified {
		missing: Vec<String>,
		reason: String,
	},
	/// A resolver failure; the stored status is left alone.
	LookupFailed {
		missing: Vec<String>,
	},
}

/// `blockedDetail`: customer-facing rejection text for an admin-blocked
/// domain.
pub fn blocked_detail(domain_name: &str, message: Option<&str>) -> String {
	let base = format!("Email was not sent. Sending from {domain_name} has been blocked.");
	match message.map(str::trim).filter(|m| !m.is_empty()) {
		Some(message) => format!("{base} {message}"),
		None => base,
	}
}

/// `dnsFailureReason`.
pub fn dns_failure_reason(failed: &[String]) -> String {
	match failed {
		[] => "One or more DNS records could not be verified".to_string(),
		[only] => format!("Your {only} record is missing or incorrect"),
		[rest @ .., last] => format!(
			"Your {}, and {last} records are missing or incorrect",
			rest.join(", ")
		),
	}
}

/// The `domain` columns [`ensure_sending_domain_verified`] reads.
#[derive(Debug, Clone, FromRow)]
struct DomainRow {
	domain: String,
	status: String,
	system_verified: bool,
	is_sending_email_enabled: bool,
	is_receiving_email_enabled: bool,
	is_click_tracking_enabled: bool,
	is_open_tracking_enabled: bool,
	smtp_provider_id: Option<String>,
	sending_blocked_at: Option<chrono::NaiveDateTime>,
	sending_blocked_message: Option<String>,
}

/// `duplicateSpfDetail`: when SPF fails, whether the cause is duplicate
/// `v=spf1` records, so the customer sees an actionable reason. `None` when
/// the records are fine or unresolvable (the caller falls back to the
/// generic reason). Local/dev names are skipped.
async fn duplicate_spf_detail(verifier: &DnsVerifier, spf_fqdn: Option<&str>) -> Option<String> {
	let spf_fqdn = spf_fqdn?;
	if verifier.is_local(spf_fqdn) {
		return None;
	}
	// Resolver errors fall through to the generic reason.
	let records = verifier.public_txt_flat(spf_fqdn).await?;
	let count = count_spf_records(&records);
	(count > 1).then(|| duplicate_spf_reason(count))
}

async fn mark_record(
	db: &PgPool,
	id: &str,
	status: &str,
	verification_error: Option<&str>,
) -> sqlx::Result<()> {
	// `updated_at`: drizzle's `$onUpdate` on the table.
	sqlx::query(
		"UPDATE domain_dns_record SET status = $2::domain_status, verification_error = $3, \
		 updated_at = $4 WHERE id = $1",
	)
	.bind(id)
	.bind(status)
	.bind(verification_error)
	.bind(reloop_service::billing::now_millis())
	.execute(db)
	.await?;
	Ok(())
}

/// `ensureSendingDomainVerified`: live-checks every DNS record required for
/// this domain before a send. A stored "active" flag is not enough: the
/// customer may have deleted the records at their DNS host since the last
/// verification job.
///
/// A definitive mismatch marks the domain unverified. A resolver timeout
/// blocks this send and leaves the stored status alone. Suspended domains
/// stay suspended. Admin-blocked domains are rejected before any DNS lookup.
pub async fn ensure_sending_domain_verified(
	db: &PgPool,
	verifier: &DnsVerifier,
	domain_id: &str,
	organization_id: &str,
) -> anyhow::Result<SendingDomainDnsResult> {
	let row: Option<DomainRow> = sqlx::query_as(
		"SELECT domain, status::text AS status, system_verified, is_sending_email_enabled, \
		 is_receiving_email_enabled, is_click_tracking_enabled, is_open_tracking_enabled, \
		 smtp_provider_id, sending_blocked_at, sending_blocked_message FROM domain \
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(domain_id)
	.bind(organization_id)
	.fetch_optional(db)
	.await?;

	let Some(row) = row else {
		return Ok(SendingDomainDnsResult::NotFound);
	};
	if row.sending_blocked_at.is_some() {
		return Ok(SendingDomainDnsResult::Blocked {
			message: row.sending_blocked_message,
		});
	}
	if row.status == "suspended" {
		return Ok(SendingDomainDnsResult::Suspended);
	}
	if !row.is_sending_email_enabled {
		return Ok(SendingDomainDnsResult::SendingDisabled);
	}

	let dns_records: Vec<StoredDnsRecord> = sqlx::query_as(
		"SELECT id, record_type::text AS record_type, value, fqdn, priority, \
		 purpose::text AS purpose, status::text AS status FROM domain_dns_record \
		 WHERE domain_id = $1 AND deleted_at IS NULL",
	)
	.bind(domain_id)
	.fetch_all(db)
	.await?;

	let flags = DomainCheckFlags {
		is_sending_email_enabled: row.is_sending_email_enabled,
		is_receiving_email_enabled: row.is_receiving_email_enabled,
		is_click_tracking_enabled: row.is_click_tracking_enabled,
		is_open_tracking_enabled: row.is_open_tracking_enabled,
		uses_external_relay: row.smtp_provider_id.is_some(),
	};
	let tracking_enabled = flags.is_click_tracking_enabled || flags.is_open_tracking_enabled;
	let (missing_config, checks) = plan_domain_dns_checks(&dns_records, &flags);
	let outcomes: Vec<(String, &'static str, Outcome)> =
		join_all(checks.iter().map(|check| async move {
			(
				check.id.clone(),
				check.label.as_str(),
				check.run(verifier).await,
			)
		}))
		.await;
	let results: Vec<(&str, Outcome)> = outcomes
		.iter()
		.map(|(_, label, outcome)| (*label, *outcome))
		.collect();
	let summary = summarize_dns_checks(&missing_config, &results);

	let ids_with = |wanted: Outcome| -> Vec<&str> {
		outcomes
			.iter()
			.filter(|(_, _, outcome)| *outcome == wanted)
			.map(|(id, _, _)| id.as_str())
			.collect()
	};

	match summary {
		DnsCheckSummary::Ok => {
			let already_verified = row.status == "active"
				&& row.system_verified
				&& outcomes.iter().all(|(id, _, _)| {
					dns_records
						.iter()
						.find(|record| &record.id == id)
						.is_some_and(|record| record.status == "active")
				});
			if !already_verified {
				// Proven DNS control: the domain now belongs to this org only.
				if proves_dns_control(&results) {
					transfer_domain_ownership(db, domain_id, organization_id, &row.domain).await?;
				}
				let now = reloop_service::billing::now_millis();
				sqlx::query(
					"UPDATE domain SET status = 'active', system_verified = true, \
					 user_verified_domain = true, last_verified_at = $2, \
					 verification_failed_reason = NULL, is_tracking_domain = $3, updated_at = $2 \
					 WHERE id = $1",
				)
				.bind(domain_id)
				.bind(now)
				.bind(tracking_enabled)
				.execute(db)
				.await?;
				for (id, _, _) in &outcomes {
					mark_record(db, id, "active", None).await?;
				}
			}
			Ok(SendingDomainDnsResult::Ok)
		}
		DnsCheckSummary::LookupFailed { missing } => {
			for id in ids_with(Outcome::Match) {
				mark_record(db, id, "active", None).await?;
			}
			Ok(SendingDomainDnsResult::LookupFailed { missing })
		}
		DnsCheckSummary::Unverified { missing, reason } => {
			let failed_ids = {
				let mut ids: Vec<&str> = Vec::new();
				for id in ids_with(Outcome::Mismatch) {
					if !ids.contains(&id) {
						ids.push(id);
					}
				}
				ids
			};
			let passed_ids = ids_with(Outcome::Match);

			// Surface an actionable reason when SPF fails due to duplicate records.
			let detail_reason = if missing.iter().any(|label| label == "SPF") {
				let spf_fqdn = dns_records
					.iter()
					.find(|r| r.record_type == "TXT" && r.value.starts_with("v=spf1"))
					.map(|r| r.fqdn.as_str());
				duplicate_spf_detail(verifier, spf_fqdn).await
			} else {
				None
			};
			let failure_reason = detail_reason.clone().unwrap_or(reason);

			sqlx::query(
				"UPDATE domain SET status = 'failed', system_verified = false, \
				 verification_failed_reason = $2, is_tracking_domain = false, updated_at = $3 \
				 WHERE id = $1",
			)
			.bind(domain_id)
			.bind(&failure_reason)
			.bind(reloop_service::billing::now_millis())
			.execute(db)
			.await?;
			let record_error = detail_reason
				.as_deref()
				.unwrap_or("DNS record is missing or does not match");
			for id in failed_ids {
				mark_record(db, id, "failed", Some(record_error)).await?;
			}
			for id in passed_ids {
				mark_record(db, id, "active", None).await?;
			}

			Ok(SendingDomainDnsResult::Unverified {
				missing,
				reason: failure_reason,
			})
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn blocked_detail_appends_a_trimmed_note() {
		assert_eq!(
			blocked_detail("acme.com", None),
			"Email was not sent. Sending from acme.com has been blocked."
		);
		assert_eq!(
			blocked_detail("acme.com", Some("  ")),
			"Email was not sent. Sending from acme.com has been blocked."
		);
		assert_eq!(
			blocked_detail("acme.com", Some(" Spam reports. ")),
			"Email was not sent. Sending from acme.com has been blocked. Spam reports."
		);
	}

	#[test]
	fn dns_failure_reason_lists_records() {
		assert_eq!(
			dns_failure_reason(&[]),
			"One or more DNS records could not be verified"
		);
		assert_eq!(
			dns_failure_reason(&["SPF".into()]),
			"Your SPF record is missing or incorrect"
		);
		assert_eq!(
			dns_failure_reason(&["DKIM".into(), "SPF".into(), "DMARC".into()]),
			"Your DKIM, SPF, and DMARC records are missing or incorrect"
		);
	}

	fn record(
		id: &str,
		record_type: &str,
		value: &str,
		fqdn: &str,
		purpose: &str,
	) -> StoredDnsRecord {
		StoredDnsRecord {
			id: id.into(),
			record_type: record_type.into(),
			value: value.into(),
			fqdn: fqdn.into(),
			priority: None,
			purpose: purpose.into(),
			status: "active".into(),
		}
	}

	fn records() -> Vec<StoredDnsRecord> {
		vec![
			record(
				"dns_dkim",
				"TXT",
				"v=DKIM1; p=abc",
				"reloop._domainkey.example.com",
				"sending",
			),
			record(
				"dns_spf",
				"TXT",
				"v=spf1 include:reloop.sh -all",
				"example.com",
				"sending",
			),
			record(
				"dns_dmarc",
				"TXT",
				"v=DMARC1; p=none",
				"_dmarc.example.com",
				"sending",
			),
			record(
				"dns_cname",
				"CNAME",
				"link.reloop.sh",
				"link.example.com",
				"tracking",
			),
		]
	}

	fn ownership() -> StoredDnsRecord {
		record(
			"dns_owner",
			"TXT",
			"reloop-verification=abc123",
			"_reloop-verification.example.com",
			"sending",
		)
	}

	const SENDING_FLAGS: DomainCheckFlags = DomainCheckFlags {
		is_sending_email_enabled: true,
		is_receiving_email_enabled: false,
		is_click_tracking_enabled: true,
		is_open_tracking_enabled: false,
		uses_external_relay: false,
	};

	fn labels(checks: &[PlannedDnsCheck]) -> Vec<&'static str> {
		checks.iter().map(|c| c.label.as_str()).collect()
	}

	#[test]
	fn plans_every_record_required_to_keep_a_sending_domain_verified() {
		let (missing, checks) = plan_domain_dns_checks(&records(), &SENDING_FLAGS);
		assert!(missing.is_empty());
		assert_eq!(labels(&checks), ["DKIM", "SPF", "DMARC", "CNAME"]);
	}

	#[test]
	fn reports_records_that_are_no_longer_stored() {
		let stored: Vec<_> = records()
			.into_iter()
			.filter(|r| r.id != "dns_spf")
			.collect();
		let (missing, checks) = plan_domain_dns_checks(&stored, &SENDING_FLAGS);
		assert_eq!(missing, ["SPF"]);
		assert!(!labels(&checks).contains(&"SPF"));
	}

	#[test]
	fn relay_domains_need_no_reloop_sending_dns() {
		let relay = DomainCheckFlags {
			uses_external_relay: true,
			..SENDING_FLAGS
		};
		let (missing, checks) = plan_domain_dns_checks(&records(), &relay);
		assert!(missing.is_empty());
		assert_eq!(labels(&checks), ["CNAME"]);

		let (missing, checks) = plan_domain_dns_checks(
			&[],
			&DomainCheckFlags {
				is_click_tracking_enabled: false,
				..relay
			},
		);
		assert!(missing.is_empty());
		assert!(checks.is_empty());
	}

	#[test]
	fn receiving_prefers_the_receiving_mx_and_defaults_priority() {
		let mut sending_mx = record(
			"mx_send",
			"MX",
			"feedback.reloop.sh",
			"bounce.example.com",
			"sending",
		);
		sending_mx.priority = Some(20);
		let receiving_mx = record(
			"mx_recv",
			"MX",
			"inbound.reloop.sh",
			"example.com",
			"receiving",
		);
		let flags = DomainCheckFlags {
			is_receiving_email_enabled: true,
			..SENDING_FLAGS
		};
		let mut stored = records();
		stored.push(sending_mx.clone());
		stored.push(receiving_mx);
		let (_, checks) = plan_domain_dns_checks(&stored, &flags);
		let mx = checks.iter().find(|c| c.label == CheckLabel::Mx).unwrap();
		assert_eq!(mx.id, "mx_recv");
		assert_eq!(mx.priority, 10);

		let mut stored = records();
		stored.push(sending_mx);
		let (_, checks) = plan_domain_dns_checks(&stored, &flags);
		let mx = checks.iter().find(|c| c.label == CheckLabel::Mx).unwrap();
		assert_eq!((mx.id.as_str(), mx.priority), ("mx_send", 20));

		let (missing, _) = plan_domain_dns_checks(&records(), &flags);
		assert_eq!(missing, ["MX"]);
	}

	#[test]
	fn ownership_txt_is_checked_first_when_the_domain_is_contested() {
		let mut stored = vec![ownership()];
		stored.extend(records());
		let (_, checks) = plan_domain_dns_checks(&stored, &SENDING_FLAGS);
		assert_eq!(
			labels(&checks),
			["OWNERSHIP", "DKIM", "SPF", "DMARC", "CNAME"]
		);
	}

	#[test]
	fn ownership_txt_is_still_required_for_relay_domains() {
		let (_, checks) = plan_domain_dns_checks(
			&[ownership()],
			&DomainCheckFlags {
				is_click_tracking_enabled: false,
				uses_external_relay: true,
				..SENDING_FLAGS
			},
		);
		assert_eq!(labels(&checks), ["OWNERSHIP"]);
	}

	#[test]
	fn ownership_txt_is_not_mistaken_for_spf_dmarc_or_dkim() {
		let (missing, _) = plan_domain_dns_checks(&[ownership()], &SENDING_FLAGS);
		assert_eq!(missing, ["DKIM", "SPF", "DMARC", "CNAME"]);
	}

	#[test]
	fn only_a_per_org_record_proves_control() {
		assert!(proves_dns_control(&[("DKIM", Outcome::Match)]));
		assert!(proves_dns_control(&[("OWNERSHIP", Outcome::Match)]));
	}

	#[test]
	fn shared_records_every_org_publishes_prove_nothing() {
		assert!(!proves_dns_control(&[
			("SPF", Outcome::Match),
			("DMARC", Outcome::Match),
			("MX", Outcome::Match),
			("CNAME", Outcome::Match),
		]));
		// A relay domain with nothing to check passes vacuously; it must not
		// take the domain from another org.
		assert!(!proves_dns_control(&[]));
		assert!(!proves_dns_control(&[("DKIM", Outcome::Mismatch)]));
	}

	#[test]
	fn summary_fails_closed_when_a_published_record_no_longer_matches() {
		assert_eq!(
			summarize_dns_checks(
				&[],
				&[
					("DKIM", Outcome::Match),
					("SPF", Outcome::Mismatch),
					("DMARC", Outcome::Match),
				]
			),
			DnsCheckSummary::Unverified {
				missing: vec!["SPF".into()],
				reason: "Your SPF record is missing or incorrect".into(),
			}
		);
	}

	#[test]
	fn summary_does_not_mark_the_domain_unverified_when_dns_times_out() {
		assert_eq!(
			summarize_dns_checks(
				&[],
				&[("DKIM", Outcome::Match), ("SPF", Outcome::LookupFailed)]
			),
			DnsCheckSummary::LookupFailed {
				missing: vec!["SPF".into()],
			}
		);
	}

	#[test]
	fn summary_lists_missing_config_before_mismatches_and_wins_over_timeouts() {
		assert_eq!(
			summarize_dns_checks(
				&["DMARC".into()],
				&[("DKIM", Outcome::Mismatch), ("SPF", Outcome::LookupFailed)]
			),
			DnsCheckSummary::Unverified {
				missing: vec!["DMARC".into(), "DKIM".into()],
				reason: "Your DMARC, and DKIM records are missing or incorrect".into(),
			}
		);
		assert_eq!(
			summarize_dns_checks(&[], &[("DKIM", Outcome::Match)]),
			DnsCheckSummary::Ok
		);
	}
}
