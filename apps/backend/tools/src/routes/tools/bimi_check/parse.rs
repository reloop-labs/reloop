//! BIMI and DMARC record parsing (`bimi-parse.ts`, `lib/txt-tags.ts`).

use std::{collections::HashMap, sync::LazyLock};

use regex::Regex;
use serde::Serialize;
use utoipa::ToSchema;

use crate::routes::tools::spam_check::js;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
	Pass,
	Warn,
	Fail,
}

/// One row of `checks`, in schema order.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct BimiCheckItem {
	pub id: String,
	pub label: String,
	pub status: CheckStatus,
	pub detail: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub record: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BimiParsed {
	pub raw: String,
	pub version: Option<String>,
	/// `Some("")` when `l=` is present but empty (a declination).
	pub logo_url: Option<String>,
	pub authority_url: Option<String>,
	pub is_decline: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DmarcForBimi {
	pub present: bool,
	pub record: Option<String>,
	pub policy: Option<String>,
	pub pct: Option<i64>,
	pub enforced: bool,
}

/// `parseTxtTags`: `k=v; k2=v2`, keys lowercased, the last one wins.
pub fn parse_tags(record: &str) -> HashMap<String, String> {
	let mut tags = HashMap::new();
	for part in record.split(';') {
		let trimmed = js::trim(part);
		let Some(eq) = trimmed.find('=') else {
			continue;
		};
		if eq == 0 {
			continue;
		}
		let key = js::trim(&trimmed[..eq]).to_lowercase();
		if !key.is_empty() {
			tags.insert(key, js::trim(&trimmed[eq + 1..]).to_string());
		}
	}
	tags
}

/// `parseBimiRecord`.
pub fn parse_bimi(raw: &str) -> BimiParsed {
	let tags = parse_tags(raw);
	let logo_url = tags.get("l").cloned();
	BimiParsed {
		raw: raw.to_string(),
		version: tags.get("v").cloned(),
		is_decline: logo_url.as_deref() == Some(""),
		logo_url,
		authority_url: tags.get("a").cloned(),
	}
}

/// `parseDmarcPct`: absent or empty is 100; `None` is invalid.
pub fn parse_dmarc_pct(raw: Option<&str>) -> Option<i64> {
	static PCT: LazyLock<Regex> =
		LazyLock::new(|| Regex::new(r"^(?:100|[1-9]?[0-9])$").expect("valid pattern"));
	match raw {
		None | Some("") => Some(100),
		Some(value) if PCT.is_match(value) => value.parse().ok(),
		Some(_) => None,
	}
}

/// `evaluateDmarcForBimi`: BIMI needs p=quarantine/reject at pct=100 (the
/// subdomain policy when the record was inherited from a parent).
pub fn evaluate_dmarc(record: Option<&str>, inherited: bool) -> DmarcForBimi {
	let Some(record) = record else {
		return DmarcForBimi {
			present: false,
			record: None,
			policy: None,
			pct: None,
			enforced: false,
		};
	};
	let tags = parse_tags(record);
	let published = tags.get("p").map(|p| p.to_lowercase()).unwrap_or_default();
	let subdomain = tags.get("sp").map(|p| p.to_lowercase()).unwrap_or_default();
	let policy = if inherited && !subdomain.is_empty() {
		subdomain
	} else {
		published
	};
	let pct = parse_dmarc_pct(tags.get("pct").map(String::as_str));
	let enforced = matches!(policy.as_str(), "quarantine" | "reject") && pct == Some(100);
	DmarcForBimi {
		present: true,
		record: Some(record.to_string()),
		policy: (!policy.is_empty()).then_some(policy),
		pct,
		enforced,
	}
}

fn capitalize(text: &str) -> String {
	let mut chars = text.chars();
	chars
		.next()
		.map(|first| first.to_uppercase().chain(chars).collect())
		.unwrap_or_default()
}

pub struct UrlIssue {
	pub ok: bool,
	pub detail: String,
	pub fix: Option<String>,
}

/// `httpsUrlIssue`: is `url` an absolute HTTPS URL?
pub fn https_url_issue(url: Option<&str>, label: &str) -> UrlIssue {
	let Some(url) = url.filter(|u| !u.is_empty()) else {
		return UrlIssue {
			ok: false,
			detail: format!("No {label} URL is published."),
			fix: Some(format!(
				"Add {} with an HTTPS URL.",
				if label == "logo" { "l=" } else { "a=" }
			)),
		};
	};
	let Ok(parsed) = reqwest::Url::parse(url) else {
		return UrlIssue {
			ok: false,
			detail: format!("{} URL is not a valid URL.", capitalize(label)),
			fix: Some("Publish an absolute HTTPS URL.".into()),
		};
	};
	if parsed.scheme() != "https" {
		return UrlIssue {
			ok: false,
			detail: format!(
				"{} URL must use HTTPS (got {}:).",
				capitalize(label),
				parsed.scheme()
			),
			fix: Some("Serve the file over HTTPS with a valid certificate.".into()),
		};
	}
	UrlIssue {
		ok: true,
		detail: format!("{} URL is HTTPS.", capitalize(label)),
		fix: None,
	}
}

/// `overallVerdict`.
pub fn overall_verdict(items: &[BimiCheckItem]) -> CheckStatus {
	if items.iter().any(|i| i.status == CheckStatus::Fail) {
		CheckStatus::Fail
	} else if items.iter().any(|i| i.status == CheckStatus::Warn) {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_bimi_records() {
		let parsed = parse_bimi("v=BIMI1; l=https://x.com/logo.svg; a=https://x.com/vmc.pem");
		assert_eq!(parsed.version.as_deref(), Some("BIMI1"));
		assert_eq!(parsed.logo_url.as_deref(), Some("https://x.com/logo.svg"));
		assert_eq!(
			parsed.authority_url.as_deref(),
			Some("https://x.com/vmc.pem")
		);
		assert!(!parsed.is_decline);
		let decline = parse_bimi("v=BIMI1; l=; a=;");
		assert!(decline.is_decline);
		assert_eq!(decline.authority_url.as_deref(), Some(""));
		assert_eq!(parse_bimi("v=BIMI1").logo_url, None);
	}

	#[test]
	fn dmarc_enforcement() {
		assert_eq!(parse_dmarc_pct(None), Some(100));
		assert_eq!(parse_dmarc_pct(Some("50")), Some(50));
		assert_eq!(parse_dmarc_pct(Some("050")), None);
		assert_eq!(parse_dmarc_pct(Some("101")), None);
		let dmarc = evaluate_dmarc(Some("v=DMARC1; p=Reject"), false);
		assert!(dmarc.enforced);
		assert_eq!(dmarc.policy.as_deref(), Some("reject"));
		let dmarc = evaluate_dmarc(Some("v=DMARC1; p=reject; sp=none"), true);
		assert!(!dmarc.enforced);
		assert_eq!(dmarc.policy.as_deref(), Some("none"));
		let dmarc = evaluate_dmarc(Some("v=DMARC1; p=quarantine; pct=50"), false);
		assert!(!dmarc.enforced);
		let dmarc = evaluate_dmarc(Some("v=DMARC1"), false);
		assert_eq!((dmarc.policy, dmarc.pct), (None, Some(100)));
		assert!(!evaluate_dmarc(None, false).present);
	}

	#[test]
	fn url_issues() {
		assert!(https_url_issue(Some("https://x.com/a.svg"), "logo").ok);
		let http = https_url_issue(Some("http://x.com/a.svg"), "logo");
		assert_eq!(http.detail, "Logo URL must use HTTPS (got http:).");
		let bad = https_url_issue(Some("not a url"), "authority certificate");
		assert_eq!(bad.detail, "Authority certificate URL is not a valid URL.");
		let none = https_url_issue(None, "logo");
		assert_eq!(none.fix.as_deref(), Some("Add l= with an HTTPS URL."));
	}
}
