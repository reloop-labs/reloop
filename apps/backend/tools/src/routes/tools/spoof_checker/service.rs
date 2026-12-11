//! `evaluateSpoofability` / `checkDomainSpoofability`
//! (`spoof-checker.service.ts`): can someone send mail as this domain?

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::routes::tools::auth_checker::{
	AuthDns, AuthSpfResult, DomainAuthReport, check_domain_auth, clean_domain_input, js,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
	Critical,
	Warning,
	Info,
	Success,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpoofReason {
	pub id: String,
	pub severity: Severity,
	pub title: String,
	pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpoofNextStep {
	pub title: String,
	pub body: String,
	pub href: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SpoofVerdict {
	Spoofable,
	PartiallyProtected,
	Protected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum InboxOutcome {
	Delivered,
	Spam,
	Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpoofDmarc {
	pub published: bool,
	pub policy: Option<String>,
	pub subdomain_policy: Option<String>,
	pub percentage: Option<i64>,
	pub raw_record: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpoofSpf {
	pub published: bool,
	pub qualifier: Option<String>,
	pub lookup_count: u32,
	pub raw_record: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpoofDkim {
	pub published: bool,
	pub selector: Option<String>,
	pub key_length: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SpoofMx {
	pub published: bool,
	pub provider: Option<String>,
}

/// The spoof-checker response body (`SpoofCheckResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpoofCheckResult {
	pub domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub spoofable: bool,
	pub verdict: SpoofVerdict,
	pub headline: String,
	pub summary: String,
	pub inbox_outcome: InboxOutcome,
	pub dmarc: SpoofDmarc,
	pub spf: SpoofSpf,
	pub dkim: SpoofDkim,
	pub mx: SpoofMx,
	pub reasons: Vec<SpoofReason>,
	pub next_step: SpoofNextStep,
	#[serde(default)]
	pub subdomain_note: Option<String>,
}

/// The DMARC facts the evaluation reads (`warnings` detects "multiple").
#[derive(Debug, Clone, Default)]
pub struct DmarcFacts {
	pub published: bool,
	pub policy: Option<String>,
	pub subdomain_policy: Option<String>,
	pub percentage: Option<i64>,
	pub raw_record: Option<String>,
	pub warnings: Vec<String>,
}

/// What [`evaluate_spoofability`] reads from an auth report.
#[derive(Debug, Clone)]
pub struct SpoofInput {
	pub spf: AuthSpfResult,
	pub dmarc: DmarcFacts,
	pub dkim: SpoofDkim,
	pub mx: SpoofMx,
	pub response_time_ms: Option<u64>,
	pub resolved_at: Option<String>,
}

impl From<DomainAuthReport> for SpoofInput {
	fn from(report: DomainAuthReport) -> Self {
		Self {
			spf: report.spf,
			dmarc: DmarcFacts {
				published: report.dmarc.published,
				policy: report.dmarc.policy,
				subdomain_policy: report.dmarc.subdomain_policy,
				percentage: report.dmarc.percentage,
				raw_record: report.dmarc.raw_record,
				warnings: report.dmarc.warnings,
			},
			dkim: SpoofDkim {
				published: report.dkim.published,
				selector: report.dkim.selector,
				key_length: report.dkim.key_length,
			},
			mx: SpoofMx {
				published: report.mx.published,
				provider: report.mx.provider,
			},
			response_time_ms: Some(report.response_time_ms),
			resolved_at: Some(report.resolved_at),
		}
	}
}

fn reason(
	id: &str,
	severity: Severity,
	title: impl Into<String>,
	detail: impl Into<String>,
) -> SpoofReason {
	SpoofReason {
		id: id.into(),
		severity,
		title: title.into(),
		detail: detail.into(),
	}
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for byte in value.bytes() {
		match byte {
			b'A'..=b'Z'
			| b'a'..=b'z'
			| b'0'..=b'9'
			| b'-'
			| b'_'
			| b'.'
			| b'!'
			| b'~'
			| b'*'
			| b'\''
			| b'('
			| b')' => out.push(byte as char),
			_ => out.push_str(&format!("%{byte:02X}")),
		}
	}
	out
}

/// `evaluateSpoofability`: the decision tree, reasons and next step.
pub fn evaluate_spoofability(domain: &str, report: SpoofInput) -> SpoofCheckResult {
	let SpoofInput {
		spf,
		dmarc,
		dkim,
		mx,
		response_time_ms,
		resolved_at,
	} = report;
	let mut reasons = Vec::new();
	let yes = format!("Yes — anyone can send as you@{domain}");
	let sometimes = format!("Sometimes — fake mail can still get through as you@{domain}");

	let multiple_dmarc = dmarc
		.warnings
		.iter()
		.any(|w| w.to_lowercase().contains("multiple dmarc"));
	let spf_plus_all = spf.published && spf.qualifier.as_deref() == Some("+all");
	let spf_neutral = spf.published && spf.qualifier.as_deref() == Some("?all");
	let pct = dmarc.percentage.unwrap_or(100);
	let policy = dmarc.policy.as_deref();

	let (verdict, spoofable, inbox_outcome, headline, summary) = if spf_plus_all {
		reasons.push(reason(
			"spf-plus-all",
			Severity::Critical,
			"SPF is set to '+all' (Open Door)",
			"The '+all' directive authorizes the entire internet to send email for your domain. Attackers will pass SPF authentication.",
		));
		(
			SpoofVerdict::Spoofable,
			true,
			InboxOutcome::Delivered,
			yes,
			"Your SPF record contains '+all', which explicitly tells mail servers that every IP on the internet is authorized to send email on your behalf.".to_string(),
		)
	} else if !dmarc.published || multiple_dmarc {
		reasons.push(if multiple_dmarc {
			reason(
				"dmarc-multiple",
				Severity::Critical,
				"Multiple DMARC records (Invalid)",
				"RFC 7489 states that domains with more than one DMARC record must be treated as having no valid policy.",
			)
		} else {
			reason(
				"dmarc-missing",
				Severity::Critical,
				"Missing DMARC Record",
				"Without a DMARC policy, email receivers cannot enforce SPF or DKIM failures and will deliver unauthorized messages.",
			)
		});
		let summary = if multiple_dmarc {
			"Multiple DMARC records were found. Mailbox providers will treat multiple records as invalid and deliver unauthenticated fake emails."
		} else {
			"No DMARC record is published. Receiving mail servers like Gmail and Outlook have no instruction to block fake emails using your domain."
		};
		(
			SpoofVerdict::Spoofable,
			true,
			InboxOutcome::Delivered,
			yes,
			summary.to_string(),
		)
	} else if policy == Some("none") {
		reasons.push(reason(
			"dmarc-p-none",
			Severity::Critical,
			"DMARC is Monitoring Only ('p=none')",
			"The 'p=none' policy collects telemetry reports but does not block spoofers. This is the most common reason domains remain vulnerable.",
		));
		(
			SpoofVerdict::Spoofable,
			true,
			InboxOutcome::Delivered,
			yes,
			"Your DMARC policy is set to 'p=none' (monitoring only). Receiving servers will still deliver unauthorized emails directly to inboxes.".to_string(),
		)
	} else if policy == Some("quarantine") {
		reasons.push(reason(
			"dmarc-p-quarantine",
			Severity::Warning,
			"DMARC Policy is 'p=quarantine'",
			"Failing messages are marked as suspicious or sent to junk, but some mailbox providers may still deliver them if users check spam.",
		));
		(
			SpoofVerdict::PartiallyProtected,
			true,
			InboxOutcome::Spam,
			sometimes,
			"Your DMARC policy is set to 'p=quarantine'. Mailbox providers are instructed to move unauthenticated emails to the Spam folder rather than rejecting them.".to_string(),
		)
	} else if policy == Some("reject") && pct < 100 {
		reasons.push(reason(
			"dmarc-pct-low",
			Severity::Warning,
			format!("Partial Enforcement ('pct={pct}')"),
			format!(
				"Only {pct}% of unauthorized messages are rejected. Increase 'pct=100' to fully protect all outbound email."
			),
		));
		(
			SpoofVerdict::PartiallyProtected,
			true,
			InboxOutcome::Spam,
			sometimes,
			format!(
				"Your DMARC policy is set to 'p=reject' but only applies to {pct}% of mail. The remaining {}% is subject to weaker enforcement.",
				100 - pct
			),
		)
	} else if policy == Some("reject") && !spf.published {
		reasons.push(reason(
			"spf-missing-with-reject",
			Severity::Warning,
			"Missing SPF Record",
			"Publish a valid SPF record (e.g. 'v=spf1 include:... ~all') to ensure your legitimate sending infrastructure aligns with DMARC.",
		));
		(
			SpoofVerdict::PartiallyProtected,
			false,
			InboxOutcome::Spam,
			"Sometimes — reject is set but SPF is missing".to_string(),
			"Your DMARC policy is set to 'p=reject', but no SPF record was found. While spoofed mail with no DKIM signature is blocked, legitimate emails without DKIM will also be dropped.".to_string(),
		)
	} else if policy == Some("reject") {
		reasons.push(reason(
			"dmarc-protected",
			Severity::Success,
			"Strict DMARC Policy ('p=reject')",
			"Mailbox providers will drop and reject any message pretending to come from your domain that fails authentication.",
		));
		(
			SpoofVerdict::Protected,
			false,
			InboxOutcome::Rejected,
			format!("No, receivers are told to reject fakes as you@{domain}"),
			"Your domain enforces strict DMARC ('p=reject') and SPF protection. Major mailbox providers like Gmail, Yahoo, and Outlook are instructed to immediately discard fraudulent emails.".to_string(),
		)
	} else {
		(
			SpoofVerdict::Spoofable,
			true,
			InboxOutcome::Delivered,
			yes,
			"The domain does not have an active DMARC enforcement policy.".to_string(),
		)
	};

	let mut subdomain_note = None;
	let subdomain_policy = dmarc.subdomain_policy.as_deref();
	if dmarc.published && subdomain_policy == Some("none") && policy == Some("reject") {
		subdomain_note = Some(format!(
			"Your root domain is locked, but your subdomains have 'sp=none' and are still spoofable (e.g. ceo@mail.{domain})."
		));
		reasons.push(reason(
			"subdomain-hole",
			Severity::Warning,
			"Subdomain Vulnerability ('sp=none')",
			format!(
				"An attacker can still impersonate your brand by sending from subdomains like mail.{domain} or billing.{domain}."
			),
		));
	} else if dmarc.published && subdomain_policy == Some("reject") {
		reasons.push(reason(
			"subdomain-locked",
			Severity::Success,
			"Subdomains Locked ('sp=reject')",
			"Subdomains inherit the strict rejection policy.",
		));
	}

	if spf.published {
		let qualifier = spf.qualifier.as_deref();
		if spf_neutral {
			reasons.push(reason(
				"spf-neutral",
				Severity::Warning,
				"SPF Qualifier is Neutral ('?all')",
				"The '?all' mechanism does not tell mail servers to fail unauthorized senders. Upgrade to '~all' or '-all'.",
			));
		} else if spf.lookup_count > 10 {
			reasons.push(reason(
				"spf-permerror",
				Severity::Warning,
				format!("SPF Exceeds 10 Lookups ({}/10)", spf.lookup_count),
				"Exceeding 10 DNS lookups triggers an SPF PermError, which can cause your own legitimate emails to fail authentication.",
			));
		} else if let Some(q @ ("-all" | "~all")) = qualifier {
			reasons.push(reason(
				"spf-valid",
				Severity::Success,
				format!("SPF Configured ('{q}')"),
				format!(
					"Legitimate sending servers are specified with {}/10 DNS lookups.",
					spf.lookup_count
				),
			));
		}
	}

	if dkim.published {
		reasons.push(reason(
			"dkim-found",
			Severity::Info,
			format!(
				"DKIM Public Key Found (Selector: '{}')",
				dkim.selector.as_deref().unwrap_or("null")
			),
			match dkim.key_length.filter(|n| *n != 0) {
				Some(bits) => format!("{bits}-bit RSA key"),
				None => "Published in DNS".to_string(),
			},
		));
	} else {
		reasons.push(reason(
			"dkim-note",
			Severity::Info,
			"DKIM Selector Notice",
			"We tested common standard selectors. Your ESP (Google, SendGrid, Reloop) may use a custom selector for signing.",
		));
	}

	if !mx.published {
		reasons.push(reason(
			"mx-missing",
			Severity::Info,
			"No MX Records Published",
			"This domain cannot receive inbound email. Fake emails sent as this domain can still be delivered, but return replies will bounce.",
		));
	}

	let next_step = match verdict {
		SpoofVerdict::Spoofable => SpoofNextStep {
			title: "Lock your domain with Reloop".into(),
			body: "Add your domain in Reloop. We'll automatically generate your SPF, DKIM, and DMARC records, walk you from 'p=none' to 'p=reject', and send instant alerts if records drift.".into(),
			href: "/dashboard/signup".into(),
		},
		SpoofVerdict::PartiallyProtected => SpoofNextStep {
			title: "Upgrade to strict enforcement ('p=reject')".into(),
			body: "Move your DMARC policy from 'p=quarantine' to 'p=reject' and ensure 'pct=100' so 100% of unauthorized spoof attempts are immediately dropped.".into(),
			href: format!("/tools/auth-checker?domain={}", encode_uri_component(domain)),
		},
		SpoofVerdict::Protected => SpoofNextStep {
			title: "Your domain is protected".into(),
			body: "Send transactional and marketing emails through Reloop with full SPF, DKIM, and DMARC alignment without weakening your security policy.".into(),
			href: "/dashboard/signup".into(),
		},
	};

	SpoofCheckResult {
		domain: domain.to_string(),
		resolved_at: resolved_at
			.filter(|at| !at.is_empty())
			.unwrap_or_else(js::iso_now),
		response_time_ms: response_time_ms.unwrap_or(0),
		spoofable,
		verdict,
		headline,
		summary,
		inbox_outcome,
		dmarc: SpoofDmarc {
			published: dmarc.published,
			policy: dmarc.policy,
			subdomain_policy: dmarc.subdomain_policy,
			percentage: dmarc.percentage,
			raw_record: dmarc.raw_record,
		},
		spf: SpoofSpf {
			published: spf.published,
			qualifier: spf.qualifier,
			lookup_count: spf.lookup_count,
			raw_record: spf.raw_record,
		},
		dkim,
		mx,
		reasons,
		next_step,
		subdomain_note,
	}
}

/// Why `checkDomainSpoofability` refused the input (its `Error` message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpoofInputError {
	Empty,
	NotADomain,
}

impl SpoofInputError {
	pub fn message(self) -> &'static str {
		match self {
			Self::Empty => "Please enter a domain name (e.g. stripe.com).",
			Self::NotADomain => {
				"Enter a domain name (e.g. stripe.com). An IP address cannot be spoofed as a From domain."
			}
		}
	}
}

/// The domain `checkDomainSpoofability` evaluates: an address becomes its
/// domain (`ceo@acme.com` → `acme.com`), then `cleanDomainInput`.
pub fn spoof_domain(raw: &str) -> Result<String, SpoofInputError> {
	let mut input = js::trim(raw);
	if input.is_empty() {
		return Err(SpoofInputError::Empty);
	}
	if let Some(at) = input.rfind('@') {
		input = &input[at + 1..];
	}
	let domain = clean_domain_input(input);
	if domain.is_empty() || js::is_ip(&domain) {
		return Err(SpoofInputError::NotADomain);
	}
	Ok(domain)
}

/// `checkDomainSpoofability`.
pub async fn check_domain_spoofability<D: AuthDns>(
	dns: &D,
	raw: &str,
) -> Result<SpoofCheckResult, SpoofInputError> {
	let domain = spoof_domain(raw)?;
	// The domain is already clean, so the auth check cannot refuse it.
	let report = check_domain_auth(dns, &domain, None)
		.await
		.map_err(|_| SpoofInputError::NotADomain)?;
	Ok(evaluate_spoofability(&domain, report.into()))
}
