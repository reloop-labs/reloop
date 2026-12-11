//! `check-spf.ts`: the SPF record of the Return-Path (else From) domain,
//! with the verdict an upstream MTA stamped (`Received-SPF`,
//! `Authentication-Results`). No SPF evaluation of our own.

use reloop_dns::Lookup;

use super::{
	super::{
		js::trim,
		mime::ParsedEmail,
		report::{CheckItem, CheckStatus},
	},
	dns::{AnalyzerDns, error_code, joined},
};

const TITLE: &str = "SPF (Sender Policy Framework)";
const MULTIPLE: &str = "Multiple SPF records found (RFC 7208 violation)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpfVerdict {
	Pass,
	Neutral,
	SoftFail,
	Fail,
	None,
	PermError,
}

impl SpfVerdict {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pass => "pass",
			Self::Neutral => "neutral",
			Self::SoftFail => "softfail",
			Self::Fail => "fail",
			Self::None => "none",
			Self::PermError => "permerror",
		}
	}
}

pub struct SpfCheck {
	pub item: CheckItem,
	pub spf_domain: String,
	pub spf_record: Option<String>,
	pub result: SpfVerdict,
}

async fn fetch_spf_record<D: AnalyzerDns>(
	dns: &D,
	domain: &str,
) -> (Option<String>, Option<&'static str>) {
	let lookup = dns.txt(domain).await;
	match &lookup {
		Lookup::Answer(records) => {
			let spf: Vec<String> = joined(records)
				.into_iter()
				.filter(|r| trim(r).starts_with("v=spf1"))
				.collect();
			match spf.len() {
				0 => (None, None),
				1 => (spf.into_iter().next(), None),
				_ => (spf.into_iter().next(), Some(MULTIPLE)),
			}
		}
		Lookup::NxDomain | Lookup::NoData => (None, None),
		Lookup::Failed(_) => (None, error_code(&lookup)),
	}
}

fn header_verdict(email: &ParsedEmail) -> Option<SpfVerdict> {
	let received_spf = email.header("received-spf");
	let auth_results = email.header("authentication-results");
	if !received_spf.is_empty() {
		let lower = received_spf.to_lowercase();
		return [
			("pass", SpfVerdict::Pass),
			("softfail", SpfVerdict::SoftFail),
			("fail", SpfVerdict::Fail),
			("neutral", SpfVerdict::Neutral),
			("none", SpfVerdict::None),
		]
		.into_iter()
		.find(|(prefix, _)| lower.starts_with(prefix))
		.map(|(_, v)| v);
	}
	if auth_results.is_empty() {
		return None;
	}
	// `/spf=([a-z]+)/i`
	let lower = auth_results.to_ascii_lowercase();
	let mut from = 0;
	while let Some(at) = lower[from..].find("spf=") {
		let start = from + at + 4;
		let word: String = lower[start..]
			.chars()
			.take_while(char::is_ascii_lowercase)
			.collect();
		if !word.is_empty() {
			return match word.as_str() {
				"pass" => Some(SpfVerdict::Pass),
				"neutral" => Some(SpfVerdict::Neutral),
				"softfail" => Some(SpfVerdict::SoftFail),
				"fail" => Some(SpfVerdict::Fail),
				"none" => Some(SpfVerdict::None),
				_ => None,
			};
		}
		from = start;
	}
	None
}

pub async fn check_spf<D: AnalyzerDns>(email: &ParsedEmail, dns: &D) -> SpfCheck {
	let mut spf_domain = email.from.domain.clone();
	if let Some(rp) = email.return_path.as_deref()
		&& rp.contains('@')
		&& let Some(domain) = rp.split('@').nth(1).filter(|d| !d.is_empty())
	{
		spf_domain = domain.to_lowercase();
	}

	if spf_domain.is_empty() {
		return SpfCheck {
			spf_domain: String::new(),
			spf_record: None,
			result: SpfVerdict::None,
			item: CheckItem::new(
				"auth-spf",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				"No sender domain found to evaluate SPF.",
			)
			.recommendations(vec![
				"Ensure your email includes a valid Return-Path or From address.".into(),
			]),
		};
	}

	let verdict = header_verdict(email);
	let (record, dns_error) = fetch_spf_record(dns, &spf_domain).await;
	let ip = email.connecting_ip.as_deref();

	if dns_error.is_some_and(|e| e.contains("Multiple SPF records")) {
		return SpfCheck {
			item: CheckItem::new(
				"auth-spf",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				format!(
					"Domain {spf_domain} has multiple SPF records, causing validation to fail."
				),
			)
			.details(vec![
				format!("Domain: {spf_domain}"),
				"Issue: Multiple TXT records starting with 'v=spf1'".into(),
			])
			.recommendations(vec![
				"Merge all SPF directives into a single TXT record for this domain.".into(),
			]),
			spf_domain,
			spf_record: record,
			result: SpfVerdict::PermError,
		};
	}

	let Some(record) = record else {
		return SpfCheck {
			item: CheckItem::new(
				"auth-spf",
				TITLE,
				-1.5,
				CheckStatus::Warn,
				format!("No SPF record found published for domain \"{spf_domain}\"."),
			)
			.details(vec![
				format!("Checked domain: {spf_domain}"),
				format!("Sending IP: {}", ip.unwrap_or("Unknown")),
			])
			.recommendations(vec![format!(
				"Publish a TXT record for {spf_domain} with value: \"v=spf1 include:_spf.your-esp.com ~all\""
			)]),
			spf_domain,
			spf_record: None,
			result: SpfVerdict::None,
		};
	};

	let (item, result) = match verdict {
		Some(SpfVerdict::Pass) => (
			CheckItem::new(
				"auth-spf",
				TITLE,
				0.0,
				CheckStatus::Pass,
				format!("SPF record is valid and authorized for domain \"{spf_domain}\"."),
			)
			.details(vec![
				format!("Domain: {spf_domain}"),
				format!("Record: {record}"),
				match ip {
					Some(ip) => format!("Connecting IP: {ip}"),
					None => "Sender IP authorized".into(),
				},
			]),
			SpfVerdict::Pass,
		),
		Some(SpfVerdict::SoftFail) => (
			CheckItem::new(
				"auth-spf",
				TITLE,
				-1.0,
				CheckStatus::Warn,
				"SPF resulted in SoftFail (~all). The sending IP is not explicitly authorized.",
			)
			.details(vec![
				format!("Domain: {spf_domain}"),
				format!("Record: {record}"),
				format!("Sending IP: {}", ip.unwrap_or("Unknown")),
			])
			.recommendations(vec![format!(
				"Add your sending server's IP address or include mechanism to the SPF record of {spf_domain}."
			)]),
			SpfVerdict::SoftFail,
		),
		Some(SpfVerdict::Fail) => (
			CheckItem::new(
				"auth-spf",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				"SPF resulted in Hard Fail (-all). The sending IP is explicitly unauthorized.",
			)
			.details(vec![
				format!("Domain: {spf_domain}"),
				format!("Record: {record}"),
				format!("Sending IP: {}", ip.unwrap_or("Unknown")),
			])
			.recommendations(vec![format!(
				"Authorize your sending IP or ESP include in the SPF record on {spf_domain}."
			)]),
			SpfVerdict::Fail,
		),
		_ => {
			let strict = record.contains("-all") || record.contains("~all");
			let mut item = CheckItem::new(
				"auth-spf",
				TITLE,
				if strict { 0.0 } else { -0.5 },
				if strict {
					CheckStatus::Pass
				} else {
					CheckStatus::Warn
				},
				format!("SPF record found for \"{spf_domain}\"."),
			)
			.details(vec![
				format!("Domain: {spf_domain}"),
				format!("Record: {record}"),
			]);
			if !strict {
				item = item.recommendations(vec![
					"We recommend ending your SPF record with '~all' or '-all' rather than '?all' or '+all'.".into(),
				]);
			}
			(item, SpfVerdict::Pass)
		}
	};
	SpfCheck {
		item,
		spf_domain,
		spf_record: Some(record),
		result,
	}
}
