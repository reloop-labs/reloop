//! The verdict (`evaluateColdDomain`, `formatPreciseAge`,
//! `classifyNameserverKind` in `domain-age.service.ts`). Pure: `now` and
//! the lookups are inputs, so the golden tests pin every branch.

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::rdap::{LookupStatus, ParsedRdap, parse_js_date};
use crate::routes::tools::{lookalike_watch::psl, spam_check::js};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SIGNUP: &str = "/dashboard/signup";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgeVerdict {
	TooNew,
	Cold,
	Warming,
	Established,
	Mature,
	UnknownAge,
	NotRegistered,
	Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgeSource {
	Rdap,
	None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NameserverKind {
	Production,
	RegistrarDefault,
	Parking,
	Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Age {
	pub created_at: Option<String>,
	pub age_days: Option<i64>,
	pub expires_at: Option<String>,
	pub updated_at: Option<String>,
	pub source: AgeSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Registry {
	pub registrar: Option<String>,
	pub status: Vec<String>,
	pub tld: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Nameservers {
	pub hosts: Vec<String>,
	pub provider: Option<String>,
	pub kind: NameserverKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct EmailSetup {
	pub spf: bool,
	pub dmarc: bool,
	pub dmarc_policy: Option<String>,
	pub mx: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NextStep {
	pub title: String,
	pub body: String,
	pub href: String,
}

/// `domainAgeResponse`, in schema order. Also the cached value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DomainAgeReport {
	pub domain: String,
	pub registrable_domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub verdict: AgeVerdict,
	pub headline: String,
	pub summary: String,
	pub disclaimer: String,
	pub age: Age,
	pub registry: Registry,
	pub nameservers: Nameservers,
	pub email_setup: EmailSetup,
	pub next_step: NextStep,
	pub warnings: Vec<String>,
}

pub struct EvaluateInput {
	pub domain: String,
	pub registrable_domain: String,
	pub now: DateTime<Utc>,
	pub rdap: ParsedRdap,
	pub email_setup: EmailSetup,
	pub nameservers: Nameservers,
	pub response_time_ms: u64,
	pub resolved_at: String,
}

/// `classifyNameserverKind`.
pub fn classify_nameservers(hosts: &[String]) -> NameserverKind {
	const PARKING: [&str; 9] = [
		"sedoparking.com",
		"bodis.com",
		"parkingcrew.net",
		"above.com",
		"parklogic.com",
		"dan.com",
		"afternic.com",
		"cashparking.com",
		"hugedomains.com",
	];
	const REGISTRAR_DEFAULT: [&str; 8] = [
		"registrar-servers.com",
		"domaincontrol.com",
		"name-services.com",
		"dnsimple.com",
		"worldnic.com",
		"livedns.co.uk",
		"ovh.net",
		"gandi.net",
	];
	if hosts.is_empty() {
		return NameserverKind::Unknown;
	}
	let ends = |host: &String, suffixes: &[&str]| {
		let lower = host.to_ascii_lowercase();
		suffixes.iter().any(|s| lower.ends_with(s))
	};
	if hosts.iter().any(|h| ends(h, &PARKING)) {
		return NameserverKind::Parking;
	}
	if hosts.iter().any(|h| ends(h, &REGISTRAR_DEFAULT)) {
		return NameserverKind::RegistrarDefault;
	}
	NameserverKind::Production
}

fn days_in_month(year: i32, month0: u32) -> u32 {
	let (next_year, next_month) = if month0 == 11 {
		(year + 1, 1)
	} else {
		(year, month0 + 2)
	};
	NaiveDate::from_ymd_opt(next_year, next_month, 1)
		.and_then(|d| d.pred_opt())
		.map_or(30, |d| d.day())
}

/// `formatPreciseAge`: "1 year, 2 months, 3 days".
pub fn format_precise_age(created_at: &str, now: DateTime<Utc>) -> String {
	let Some(start) = parse_js_date(created_at) else {
		return "0 days".into();
	};
	let mut years = now.year() - start.year();
	let mut months = now.month0() as i32 - start.month0() as i32;
	let mut days = now.day() as i32 - start.day() as i32;
	if days < 0 {
		months -= 1;
		// `Date.UTC(year, month, 0)`: the last day of the previous month.
		let (year, month0) = if now.month0() == 0 {
			(now.year() - 1, 11)
		} else {
			(now.year(), now.month0() - 1)
		};
		days += days_in_month(year, month0) as i32;
	}
	if months < 0 {
		years -= 1;
		months += 12;
	}
	if years < 0 {
		return "0 days".into();
	}
	let plural = |n: i32, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
	let mut parts = Vec::new();
	if years > 0 {
		parts.push(plural(years, "year"));
	}
	if months > 0 {
		parts.push(plural(months, "month"));
	}
	if days > 0 {
		parts.push(plural(days, "day"));
	}
	if parts.is_empty() {
		"0 days".into()
	} else {
		parts.join(", ")
	}
}

fn days_between(later: DateTime<Utc>, earlier: DateTime<Utc>) -> i64 {
	(later.timestamp_millis() - earlier.timestamp_millis()).div_euclid(DAY_MS)
}

fn step(title: &str, body: &str) -> NextStep {
	NextStep {
		title: title.into(),
		body: body.into(),
		href: SIGNUP.into(),
	}
}

/// `evaluateColdDomain`.
pub fn evaluate(input: EvaluateInput) -> DomainAgeReport {
	let EvaluateInput {
		domain,
		registrable_domain,
		now,
		rdap,
		email_setup,
		nameservers,
		response_time_ms,
		resolved_at,
	} = input;
	let disclaimer = "Gmail and Outlook do not publish an exact age threshold. This evaluation provides Reloop’s sending guidance based on newly registered domain filters.".to_string();
	let tld = psl::public_suffix(&registrable_domain).filter(|s| !s.is_empty());
	let mut warnings = Vec::new();
	if domain != registrable_domain {
		warnings.push(format!(
			"Age is measured for {registrable_domain} (the registered domain). {domain} does not have a separate registration date."
		));
	}
	let dns_evidence =
		!nameservers.hosts.is_empty() || email_setup.mx || email_setup.spf || email_setup.dmarc;
	let report =
		|verdict, headline: String, summary: String, age, registry, next_step, warnings| {
			DomainAgeReport {
				domain: domain.clone(),
				registrable_domain: registrable_domain.clone(),
				resolved_at: resolved_at.clone(),
				response_time_ms,
				verdict,
				headline,
				summary,
				disclaimer: disclaimer.clone(),
				age,
				registry,
				nameservers: nameservers.clone(),
				email_setup: email_setup.clone(),
				next_step,
				warnings,
			}
		};
	let unknown_step = || {
		step(
			"Publish DNS authentication",
			"Even with an unknown registration date, configure SPF, DKIM, and DMARC in Reloop before sending high-volume mail.",
		)
	};
	let registry = Registry {
		registrar: rdap.registrar.clone(),
		status: rdap.status.clone(),
		tld: tld.clone(),
	};

	// 1. No RDAP record: unregistered only when DNS has nothing either.
	if rdap.status_kind != LookupStatus::Found {
		if rdap.status_kind == LookupStatus::NotFound && !dns_evidence {
			return report(
				AgeVerdict::NotRegistered,
				"This domain isn’t registered".into(),
				format!(
					"No active registration records were found for {registrable_domain}. You cannot send emails until the domain is registered."
				),
				Age {
					created_at: None,
					age_days: None,
					expires_at: None,
					updated_at: None,
					source: AgeSource::None,
				},
				Registry {
					registrar: None,
					status: Vec::new(),
					tld,
				},
				step(
					"Register your domain",
					"Purchase and register this domain with a registrar before setting up email routing in Reloop.",
				),
				warnings,
			);
		}
		if !email_setup.spf || !email_setup.dmarc {
			warnings.push("Authentication records (SPF/DMARC) are missing.".into());
		}
		let summary = if rdap.status_kind == LookupStatus::NoRdapService {
			format!(
				"The public RDAP bootstrap does not list an age service for this TLD, but DNS shows {registrable_domain} is registered. We cannot display a creation date from rdap.org alone."
			)
		} else {
			format!(
				"Registration records for {registrable_domain} could not be read. The domain appears to be live in DNS, so it is not treated as unregistered."
			)
		};
		return report(
			AgeVerdict::UnknownAge,
			"We can’t see this domain’s age".into(),
			summary,
			Age {
				created_at: None,
				age_days: None,
				expires_at: None,
				updated_at: None,
				source: AgeSource::None,
			},
			registry,
			unknown_step(),
			warnings,
		);
	}

	// 2. Held or suspended.
	const HELD: [&str; 5] = [
		"clienthold",
		"serverhold",
		"redemptionperiod",
		"pendingdelete",
		"inactive",
	];
	if rdap
		.status
		.iter()
		.any(|s| HELD.iter().any(|h| s.to_lowercase().contains(h)))
	{
		let age_days = rdap
			.created_at
			.as_deref()
			.map(|c| parse_js_date(c).map_or(0, |created| days_between(now, created).max(0)));
		return report(
			AgeVerdict::Held,
			"Registry is holding this name".into(),
			format!(
				"The domain status indicates registry hold or pending deletion ({}). Outbound emails will fail until the hold is resolved.",
				rdap.status.join(", ")
			),
			Age {
				created_at: rdap.created_at.clone(),
				age_days,
				expires_at: rdap.expires_at.clone(),
				updated_at: rdap.updated_at.clone(),
				source: AgeSource::Rdap,
			},
			registry,
			step(
				"Resolve registry hold",
				"Contact your domain registrar to verify ownership and unlock DNS nameservers.",
			),
			warnings,
		);
	}

	// 3. No creation date (redacted by the registry).
	let Some(created_at) = rdap.created_at.clone().filter(|c| !c.is_empty()) else {
		if !email_setup.spf || !email_setup.dmarc {
			warnings.push("Authentication records (SPF/DMARC) are missing.".into());
		}
		return report(
			AgeVerdict::UnknownAge,
			"We can’t see this domain’s age".into(),
			"The registry or ccTLD redacts the public creation date. We cannot determine whether mailbox filters consider this a brand new domain.".into(),
			Age {
				created_at: None,
				age_days: None,
				expires_at: rdap.expires_at.clone(),
				updated_at: rdap.updated_at.clone(),
				source: AgeSource::None,
			},
			registry,
			unknown_step(),
			warnings,
		);
	};

	// 4. Age in days.
	let age_days =
		parse_js_date(&created_at).map_or(0, |created| days_between(now, created).max(0));
	if let Some(expires) = rdap.expires_at.as_deref().and_then(parse_js_date) {
		let until = days_between(expires, now);
		if (0..=30).contains(&until) {
			warnings.push(format!(
				"Domain expires in {until} days. Renew your domain registration to protect sender reputation."
			));
		}
	}
	if nameservers.kind == NameserverKind::Parking {
		warnings.push(
			"Nameservers point to a domain parking service rather than production email DNS."
				.into(),
		);
	}
	match (email_setup.spf, email_setup.dmarc) {
		(false, false) => warnings.push("No SPF or DMARC records published.".into()),
		(false, true) => warnings.push("SPF record is missing.".into()),
		(true, false) => warnings.push("DMARC record is missing.".into()),
		(true, true) => {}
	}

	// 5. Bands. The headline always shows the numeric age.
	let precise = format_precise_age(&created_at, now);
	let headline = format!("This domain is {precise} old");
	let (verdict, summary, next_step) = if age_days <= 7 {
		let when = match age_days {
			0 => "today".to_string(),
			1 => "1 day ago".to_string(),
			n => format!("{n} days ago"),
		};
		(
			AgeVerdict::TooNew,
			format!(
				"Registered only {when}. Major mailbox filters treat brand-new domains as high-risk cold senders. Do not send cold campaigns or newsletter blasts."
			),
			step(
				"Configure DNS records while you wait",
				"Add your domain in Reloop and publish SPF, DKIM, and DMARC now. Allow at least 14 days before starting initial sending warmups.",
			),
		)
	} else if age_days <= 30 {
		(
			AgeVerdict::Cold,
			format!(
				"Registered {age_days} days ago. Transactional trickles (e.g. password resets) are acceptable, but mass marketing or cold outreach will trigger spam filters."
			),
			step(
				"Start gradual warmup with Reloop",
				"Connect your domain to Reloop to gradually ramp up sending volume with automated reputation protection.",
			),
		)
	} else if age_days <= 90 {
		let months = age_days / 30;
		(
			AgeVerdict::Warming,
			format!(
				"Registered {age_days} days ago ({months} month{}). The domain is exiting the initial cold phase, but sudden volume spikes will still trigger spam filters.",
				if months > 1 { "s" } else { "" }
			),
			step(
				"Monitor deliverability with Reloop",
				"Authenticate your domain and monitor inbox placement across Gmail, Yahoo, and Outlook.",
			),
		)
	} else if age_days <= 365 {
		(
			AgeVerdict::Established,
			format!(
				"Registered {age_days} days ago. Mailbox providers will not reject your email purely for being newly registered. Inbox placement now depends on authentication and engagement."
			),
			step(
				"Optimize deliverability with Reloop",
				"Ensure 100% SPF/DKIM/DMARC alignment and monitor spam rates directly in your dashboard.",
			),
		)
	} else {
		(
			AgeVerdict::Mature,
			format!(
				"Registered {precise} ago ({} days). Domain age is completely mature and will not impact email deliverability.",
				js::locale_integer(age_days)
			),
			step(
				"Send high-volume email with Reloop",
				"Scale your transactional and marketing emails with Reloop's developer API and SMTP infrastructure.",
			),
		)
	};
	report(
		verdict,
		headline,
		summary,
		Age {
			created_at: Some(created_at),
			age_days: Some(age_days),
			expires_at: rdap.expires_at.clone(),
			updated_at: rdap.updated_at.clone(),
			source: AgeSource::Rdap,
		},
		registry,
		next_step,
		warnings,
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn at(text: &str) -> DateTime<Utc> {
		parse_js_date(text).unwrap()
	}

	#[test]
	fn precise_ages() {
		let now = at("2026-03-15T12:00:00Z");
		assert_eq!(
			format_precise_age("2026-03-15T00:00:00.000Z", now),
			"0 days"
		);
		assert_eq!(
			format_precise_age("2026-03-11T00:00:00.000Z", now),
			"4 days"
		);
		assert_eq!(
			format_precise_age("2025-01-20T00:00:00.000Z", now),
			"1 year, 1 month, 23 days"
		);
		assert_eq!(
			format_precise_age("2027-01-01T00:00:00.000Z", now),
			"0 days"
		);
		// Borrows one month only, as TS does: 2 months, -30 days + 28 → "1 month".
		let now = at("2026-03-01T00:00:00Z");
		assert_eq!(
			format_precise_age("2026-01-31T00:00:00.000Z", now),
			"1 month"
		);
	}

	#[test]
	fn nameserver_kinds() {
		let hosts = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
		assert_eq!(classify_nameservers(&[]), NameserverKind::Unknown);
		assert_eq!(
			classify_nameservers(&hosts(&["ns1.SEDOPARKING.com"])),
			NameserverKind::Parking
		);
		assert_eq!(
			classify_nameservers(&hosts(&["dns1.registrar-servers.com", "ns1.bodis.com"])),
			NameserverKind::Parking
		);
		assert_eq!(
			classify_nameservers(&hosts(&["ns01.domaincontrol.com"])),
			NameserverKind::RegistrarDefault
		);
		assert_eq!(
			classify_nameservers(&hosts(&["ns1.google.com"])),
			NameserverKind::Production
		);
	}
}
