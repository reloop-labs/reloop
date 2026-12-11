//! `check-dmarc.ts`: the From domain's DMARC record (falling back to the
//! last two labels) and relaxed alignment of the SPF and DKIM results.

use reloop_dns::Lookup;

use super::{
	super::{
		js::trim,
		mime::ParsedEmail,
		report::{CheckItem, CheckStatus},
	},
	dkim::{DkimCheck, DkimVerdict},
	dns::{AnalyzerDns, joined},
	spf::{SpfCheck, SpfVerdict},
};

const TITLE: &str = "DMARC (Domain-based Message Authentication)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmarcVerdict {
	Pass,
	Fail,
	None,
}

impl DmarcVerdict {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pass => "pass",
			Self::Fail => "fail",
			Self::None => "none",
		}
	}
}

pub struct DmarcCheck {
	pub item: CheckItem,
	/// `none`, `quarantine`, `reject` or `none_found`.
	pub policy: &'static str,
	pub result: DmarcVerdict,
}

/// `getOrgDomain`: the last two labels (no public suffix list, as in TS).
fn org_domain(domain: &str) -> String {
	let parts: Vec<&str> = domain.split('.').collect();
	if parts.len() <= 2 {
		domain.to_string()
	} else {
		parts[parts.len() - 2..].join(".")
	}
}

async fn first_dmarc<D: AnalyzerDns>(dns: &D, host: &str) -> Option<String> {
	match dns.txt(host).await {
		Lookup::Answer(records) => joined(&records)
			.into_iter()
			.find(|r| trim(r).starts_with("v=DMARC1")),
		_ => None,
	}
}

async fn fetch_dmarc<D: AnalyzerDns>(dns: &D, domain: &str) -> (Option<String>, String) {
	let query_host = format!("_dmarc.{domain}");
	if let Some(record) = first_dmarc(dns, &query_host).await {
		return (Some(record), query_host);
	}
	let org = org_domain(domain);
	if org != domain {
		let org_host = format!("_dmarc.{org}");
		if let Some(record) = first_dmarc(dns, &org_host).await {
			return (Some(record), org_host);
		}
	}
	(None, query_host)
}

fn policy_tag(record: &str) -> String {
	let mut policy = None;
	for part in record.split(';') {
		if let Some(eq) = part.find('=')
			&& eq > 0
			&& trim(&part[..eq]).to_lowercase() == "p"
		{
			policy = Some(trim(&part[eq + 1..]).to_string());
		}
	}
	policy
		.filter(|p| !p.is_empty())
		.unwrap_or_else(|| "none".into())
		.to_lowercase()
}

pub async fn check_dmarc<D: AnalyzerDns>(
	email: &ParsedEmail,
	spf: &SpfCheck,
	dkim: &DkimCheck,
	dns: &D,
) -> DmarcCheck {
	let from = email.from.domain.to_lowercase();
	if from.is_empty() {
		return DmarcCheck {
			item: CheckItem::new(
				"auth-dmarc",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				"No sender domain found in From header to check DMARC.",
			)
			.recommendations(vec![
				"Ensure email has a valid From: address with domain.".into(),
			]),
			policy: "none_found",
			result: DmarcVerdict::None,
		};
	}

	let (record, query_host) = fetch_dmarc(dns, &from).await;
	let Some(record) = record else {
		return DmarcCheck {
			item: CheckItem::new(
				"auth-dmarc",
				TITLE,
				-1.5,
				CheckStatus::Warn,
				format!("No DMARC policy found published at \"{query_host}\"."),
			)
			.details(vec![
				format!("Queried: {query_host}"),
				"Major inbox providers (Gmail, Yahoo) require a DMARC policy for high delivery rates.".into(),
			])
			.recommendations(vec![format!(
				"Publish a TXT record at \"_dmarc.{from}\" with value: \"v=DMARC1; p=none; rua=mailto:dmarc-reports@{from}\""
			)]),
			policy: "none_found",
			result: DmarcVerdict::None,
		};
	};

	let policy: &'static str = match policy_tag(&record).as_str() {
		"quarantine" => "quarantine",
		"reject" => "reject",
		_ => "none",
	};

	let spf_domain = spf.spf_domain.to_lowercase();
	let spf_matches = spf_domain == from
		|| from.ends_with(&format!(".{spf_domain}"))
		|| org_domain(&spf_domain) == org_domain(&from);
	let spf_aligned = spf.result == SpfVerdict::Pass && spf_matches;

	let dkim_domain = dkim.domain.as_deref().unwrap_or("").to_lowercase();
	let dkim_matches = dkim_domain == from
		|| from.ends_with(&format!(".{dkim_domain}"))
		|| (!dkim_domain.is_empty() && org_domain(&dkim_domain) == org_domain(&from));
	let dkim_aligned = dkim.result == DkimVerdict::Pass && dkim_matches;

	if !(spf_aligned || dkim_aligned) {
		let mark = match policy {
			"reject" => -2.5,
			"quarantine" => -2.0,
			_ => -1.5,
		};
		let consequence = match policy {
			"reject" => "Your DMARC policy is 'reject', meaning receivers will reject this email.",
			"quarantine" => {
				"Your DMARC policy is 'quarantine', meaning receivers will send this to spam."
			}
			_ => "Your DMARC policy is 'none', so receivers monitor without rejecting.",
		};
		let spf_on = if spf.spf_domain.is_empty() {
			"unknown"
		} else {
			spf.spf_domain.as_str()
		};
		let signed_by = dkim
			.domain
			.as_deref()
			.filter(|d| !d.is_empty())
			.unwrap_or("unsigned");
		return DmarcCheck {
			item: CheckItem::new(
				"auth-dmarc",
				TITLE,
				mark,
				CheckStatus::Fail,
				format!(
					"DMARC authentication failed: neither SPF nor DKIM is aligned with From domain \"{from}\"."
				),
			)
			.details(vec![
				format!("Policy: {policy} (record: {record})"),
				format!(
					"SPF Alignment: {} (SPF evaluated on: {spf_on})",
					if spf_aligned { "Aligned" } else { "Misaligned" }
				),
				format!(
					"DKIM Alignment: {} (Signed by: {signed_by})",
					if dkim_aligned {
						"Aligned"
					} else {
						"Misaligned"
					}
				),
				consequence.into(),
			])
			.recommendations(vec![format!(
				"Align your DKIM signature domain (d=) or your Return-Path domain to match \"{from}\"."
			)]),
			policy,
			result: DmarcVerdict::Fail,
		};
	}

	let mut item = CheckItem::new(
		"auth-dmarc",
		TITLE,
		0.0,
		CheckStatus::Pass,
		format!(
			"DMARC authentication passed with policy \"{policy}\" (at least one aligned signature)."
		),
	)
	.details(vec![
		format!("Record: {record}"),
		format!("Policy: p={policy}"),
		format!(
			"SPF Alignment: {}",
			if spf_aligned {
				"Aligned (Pass)"
			} else {
				"Not aligned"
			}
		),
		format!(
			"DKIM Alignment: {}",
			if dkim_aligned {
				"Aligned (Pass)"
			} else {
				"Not aligned"
			}
		),
	]);
	if policy == "none" {
		item = item.recommendations(vec![
			"Once your aligned authentication is stable, consider upgrading your policy to 'p=quarantine' or 'p=reject'.".into(),
		]);
	}
	DmarcCheck {
		item,
		policy,
		result: DmarcVerdict::Pass,
	}
}
