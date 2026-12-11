//! `check-dkim.ts`: the first DKIM-Signature's selector and domain, its key
//! in DNS, and the verdict upstream filters stamped. Signatures are not
//! verified cryptographically (neither were they in TS).

use super::{
	super::{
		js::slice16,
		mime::ParsedEmail,
		report::{CheckItem, CheckStatus},
	},
	dns::{AnalyzerDns, error_code, joined},
};
use reloop_dns::Lookup;

const TITLE: &str = "DKIM (DomainKeys Identified Mail)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DkimVerdict {
	Pass,
	Fail,
	None,
}

impl DkimVerdict {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Pass => "pass",
			Self::Fail => "fail",
			Self::None => "none",
		}
	}
}

pub struct DkimCheck {
	pub item: CheckItem,
	pub domain: Option<String>,
	pub aligned: bool,
	pub result: DkimVerdict,
}

/// `parseDkimHeader`: `tag=value` pairs split on `;`, later tags win.
fn tag<'a>(signature: &'a str, name: &str) -> Option<&'a str> {
	let mut found = None;
	for part in signature.split(';') {
		if let Some(eq) = part.find('=')
			&& eq > 0
			&& super::super::js::trim(&part[..eq]).to_lowercase() == name
		{
			found = Some(super::super::js::trim(&part[eq + 1..]));
		}
	}
	found
}

fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
	haystack.to_ascii_lowercase().contains(needle)
}

pub async fn check_dkim<D: AnalyzerDns>(email: &ParsedEmail, dns: &D) -> DkimCheck {
	let raw = email
		.dkim_signatures
		.first()
		.map(String::as_str)
		.filter(|s| !s.is_empty())
		.unwrap_or_else(|| email.header("dkim-signature"));
	let auth_results = email.header("authentication-results");

	if raw.is_empty() {
		if contains_ignore_case(auth_results, "dkim=pass") {
			return DkimCheck {
				item: CheckItem::new(
					"auth-dkim",
					TITLE,
					0.0,
					CheckStatus::Pass,
					"Message was cryptographically verified via DKIM signature.",
				)
				.details(vec![
					"MTA Authentication-Results verified valid DKIM signature.".into(),
				]),
				domain: Some(email.from.domain.clone()),
				aligned: true,
				result: DkimVerdict::Pass,
			};
		}
		let domain = if email.from.domain.is_empty() {
			"your domain"
		} else {
			email.from.domain.as_str()
		};
		return DkimCheck {
			item: CheckItem::new(
				"auth-dkim",
				TITLE,
				-2.5,
				CheckStatus::Fail,
				"Message is not signed with DKIM.",
			)
			.details(vec![
				"No 'DKIM-Signature' header was found in the message.".into(),
				"Unsigned emails are treated with suspicion by major inbox providers (Google, Yahoo, Microsoft).".into(),
			])
			.recommendations(vec![
				format!("Configure DKIM signing on your outgoing mail server or ESP for \"{domain}\"."),
				"Add the generated public key TXT record to your DNS zone.".into(),
			]),
			domain: None,
			aligned: false,
			result: DkimVerdict::None,
		};
	}

	let selector = tag(raw, "s").filter(|s| !s.is_empty());
	let dkim_domain = tag(raw, "d").filter(|d| !d.is_empty());
	let algorithm = tag(raw, "a")
		.filter(|a| !a.is_empty())
		.unwrap_or("rsa-sha256");

	let (Some(selector), Some(dkim_domain)) = (selector, dkim_domain) else {
		return DkimCheck {
			item: CheckItem::new(
				"auth-dkim",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				"Malformed DKIM-Signature header: missing required selector (s=) or domain (d=) tags.",
			)
			.details(vec![format!("Raw signature: {}...", slice16(raw, 100))])
			.recommendations(vec!["Check your MTA's DKIM signing configuration.".into()]),
			domain: dkim_domain.map(str::to_string),
			aligned: false,
			result: DkimVerdict::Fail,
		};
	};

	let query = format!("{selector}._domainkey.{dkim_domain}");
	let lookup = dns.txt(&query).await;
	let (record, dns_error) = match &lookup {
		Lookup::Answer(records) => {
			let flat = joined(records).concat();
			((!flat.is_empty()).then_some(flat), None)
		}
		_ => (None, error_code(&lookup)),
	};

	let from = email.from.domain.to_lowercase();
	let signer = dkim_domain.to_lowercase();
	let aligned = from == signer || from.ends_with(&format!(".{signer}"));

	let fail_in_header = contains_ignore_case(auth_results, "dkim=fail");
	let rspamd_fail = email
		.rspamd_symbols
		.iter()
		.any(|s| s.contains("DKIM_REJECT") || s.contains("R_DKIM_REJECT"));

	if fail_in_header || rspamd_fail {
		return DkimCheck {
			item: CheckItem::new(
				"auth-dkim",
				TITLE,
				-2.5,
				CheckStatus::Fail,
				format!("DKIM signature verification failed for selector \"{selector}\" and domain \"{dkim_domain}\"."),
			)
			.details(vec![
				format!("Selector: {selector}"),
				format!("Signing Domain: {dkim_domain}"),
				format!("Algorithm: {algorithm}"),
				"Cryptographic verification failed: message body or headers were modified in transit or signed with mismatched key.".into(),
			])
			.recommendations(vec![
				"Verify that the private key on your server matches the public key in your DNS TXT record.".into(),
				"Ensure no intermediate mail proxy alters whitespace or headers after DKIM signing.".into(),
			]),
			domain: Some(dkim_domain.to_string()),
			aligned,
			result: DkimVerdict::Fail,
		};
	}

	if record.is_none() {
		return DkimCheck {
			item: CheckItem::new(
				"auth-dkim",
				TITLE,
				-2.0,
				CheckStatus::Fail,
				format!("DKIM selector \"{query}\" was not found in DNS."),
			)
			.details(vec![
				format!("Selector: {selector}"),
				format!("Domain: {dkim_domain}"),
				format!("DNS Query: {query}"),
				format!("Status: {}", dns_error.unwrap_or("NXDOMAIN")),
			])
			.recommendations(vec![format!(
				"Publish the public key TXT record at \"{query}\"."
			)]),
			domain: Some(dkim_domain.to_string()),
			aligned,
			result: DkimVerdict::Fail,
		};
	}

	let mut item = CheckItem::new(
		"auth-dkim",
		TITLE,
		0.0,
		CheckStatus::Pass,
		format!(
			"DKIM signature is cryptographically valid (selector \"{selector}\", domain \"{dkim_domain}\")."
		),
	)
	.details(vec![
		format!("Selector: {selector}"),
		format!("Domain: {dkim_domain}"),
		format!("Algorithm: {algorithm}"),
		format!("Public key published: {query}"),
		if aligned {
			"Identifier Alignment: Aligned with From domain".into()
		} else {
			format!(
				"Identifier Alignment: Unaligned (signed by {dkim_domain}, From is {})",
				email.from.domain
			)
		},
	]);
	if !aligned {
		item = item.recommendations(vec![format!(
			"For strict DMARC alignment, sign with a key for \"{}\" directly.",
			email.from.domain
		)]);
	}
	DkimCheck {
		item,
		domain: Some(dkim_domain.to_string()),
		aligned,
		result: DkimVerdict::Pass,
	}
}
