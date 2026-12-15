//! `@reloop/db/rdap-registry`: authoritative RDAP bases for TLDs IANA's
//! bootstrap and rdap.org often miss (`RDAP_REGISTRY_BASES`), and the
//! endpoint order a lookup tries (`rdapEndpointsForDomain`). Suffixes come
//! from [`crate::psl`] (`tldts` `getPublicSuffix`, default options).

use std::collections::HashMap;

const IDENTITY_DIGITAL: &str = "https://rdap.identitydigital.services/rdap/domain/";
const COCCA: &str = "https://rdap.coccaregistry.org/domain/";
const AFNIC: &str = "https://rdap.nic.fr/domain/";

/// `RDAP_REGISTRY_BASES[tld]`.
pub fn rdap_registry_base(tld: &str) -> Option<String> {
	let base = match tld {
		"ac" | "ag" | "au" | "bz" | "gi" | "io" | "lc" | "me" | "mn" | "mu" | "pr" | "sc"
		| "sh" | "vc" => IDENTITY_DIGITAL,
		"af" | "gy" | "hn" | "ht" | "ki" | "ms" | "nf" | "sb" | "tl" => COCCA,
		// `CENTRALNIC(tld)`.
		"bh" | "fm" | "fo" | "gd" | "pw" | "vg" => {
			return Some(format!("https://rdap.centralnic.com/{tld}/domain/"));
		}
		"fr" => AFNIC,
		"pm" => "https://rdap.nic.pm/domain/",
		"re" => "https://rdap.nic.re/domain/",
		"tf" => "https://rdap.nic.tf/domain/",
		"wf" => "https://rdap.nic.wf/domain/",
		"yt" => "https://rdap.nic.yt/domain/",
		"ad" => "https://rdap.nic.ad/domain/",
		"ai" => "https://rdap.whois.ai/domain/",
		"ar" => "https://rdap.nic.ar/domain/",
		"br" => "https://rdap.registro.br/domain/",
		"bw" => "https://rdap.nic.net.bw/domain/",
		"ca" => "https://rdap.ca.fury.ca/domain/",
		"cc" => "https://tld-rdap.verisign.com/cc/v1/domain/",
		"ch" => "https://rdap.nic.ch/domain/",
		"ci" => "https://rdap.nic.ci/domain/",
		"co" => "https://rdap.registry.co/co/domain/",
		"cr" => "https://rdap.nic.cr/domain/",
		"cv" => "https://rdap.nic.cv/domain/",
		"cx" => "https://rdap.nic.cx/domain/",
		"cz" => "https://rdap.nic.cz/domain/",
		"de" => "https://rdap.denic.de/domain/",
		"dm" => "https://rdap.dmdomains.dm/rdap/domain/",
		"ec" => "https://rdap.registry.ec/domain/",
		"fi" => "https://rdap.fi/rdap/rdap/domain/",
		"ga" => "https://rdap.nic.ga/domain/",
		"gs" => "https://rdap.nic.gs/domain/",
		"id" => "https://rdap.pandi.id/rdap/domain/",
		"in" => "https://rdap.registry.in/domain/",
		"is" => "https://rdap.isnic.is/domain/",
		"ke" => "https://rdap.kenic.or.ke/domain/",
		"ky" => "https://whois.kyregistry.ky/rdap/domain/",
		"kz" => "https://rdap.nic.kz/domain/",
		"lb" => "https://rdap.lbdr.org.lb/domain/",
		"li" => "https://rdap.nic.li/domain/",
		"mr" => "https://rdap.nic.mr/domain/",
		"mz" => "https://rdap.nic.mz/domain/",
		"nl" => "https://rdap.sidn.nl/domain/",
		"no" => "https://rdap.norid.no/domain/",
		"om" => "https://rdap.registry.om/domain/",
		"pn" => "https://rdap.nominet.uk/pn/domain/",
		"ru" => "https://cctld.ru/tci-ripn-rdap/domain/",
		"sd" => "https://rdap.nic.sd/domain/",
		"sg" => "https://rdap.sgnic.sg/rdap/domain/",
		"si" => "https://rdap.register.si/domain/",
		"sn" => "https://rdap.nic.sn/domain/",
		"so" => "https://rdap.nic.so/domain/",
		"ss" => "https://rdap.nic.ss/domain/",
		"td" => "https://rdap.nic.td/domain/",
		"th" => "https://rdap.thains.co.th/domain/",
		"to" => "https://rdap.tonicregistry.to/rdap/domain/",
		"tv" => "https://rdap.nic.tv/domain/",
		"tz" => "https://whois.tznic.or.tz/rdap/domain/",
		"ua" => "https://rdap.hostmaster.ua/domain/",
		"uk" => "https://rdap.nominet.uk/uk/domain/",
		"us" => "https://rdap.nic.us/domain/",
		"uz" => "https://rdap.cctld.uz/domain/",
		"ve" => "https://rdap.nic.ve/rdap/domain/",
		"vi" => "https://rdap.nic.vi/domain/",
		"ws" => "https://rdap.website.ws/domain/",
		"zm" => "https://rdap.nic.zm/domain/",
		_ => return None,
	};
	Some(base.to_string())
}

/// JS `String.prototype.trim` (also strips U+FEFF, which Rust's does not).
pub(crate) fn js_trim(text: &str) -> &str {
	text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `encodeURIComponent` (UTF-8, unreserved set `A-Z a-z 0-9 - _ . ! ~ * ' ( )`).
fn encode_uri_component(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for byte in text.bytes() {
		if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
			out.push(byte as char);
		} else {
			out.push_str(&format!("%{byte:02X}"));
		}
	}
	out
}

/// `joinRdapDomainUrl`.
pub fn join_rdap_domain_url(base: &str, domain: &str) -> String {
	let trimmed = js_trim(base).trim_end_matches('/');
	let encoded = encode_uri_component(&domain.to_lowercase());
	// `/\/domain$/i`
	let ends_with_domain = trimmed.len() >= 7
		&& trimmed.is_char_boundary(trimmed.len() - 7)
		&& trimmed[trimmed.len() - 7..].eq_ignore_ascii_case("/domain");
	if ends_with_domain {
		format!("{trimmed}/{encoded}")
	} else {
		format!("{trimmed}/domain/{encoded}")
	}
}

/// `rdapTldCandidates`: the public suffix (`co.uk`), then the last label.
pub fn rdap_tld_candidates(registrable_domain: &str) -> Vec<String> {
	let domain = registrable_domain.to_lowercase();
	// `domain.split(".").pop()`: the text after the last dot ("" for "a.").
	let last_label = domain.rsplit('.').next().unwrap_or("").to_string();
	let suffix = crate::psl::public_suffix(&domain)
		.filter(|s| !s.is_empty())
		.or_else(|| Some(last_label.clone()).filter(|l| !l.is_empty()))
		.unwrap_or_default()
		.to_lowercase();
	let suffix = suffix.trim_start_matches('.').to_string();
	let last = if last_label.is_empty() {
		suffix.clone()
	} else {
		last_label
	};
	let mut out: Vec<String> = Vec::new();
	for label in [suffix, last] {
		if !label.is_empty() && !out.contains(&label) {
			out.push(label);
		}
	}
	out
}

/// `catalogBaseForDomain`.
pub fn catalog_base_for_domain(registrable_domain: &str) -> Option<String> {
	rdap_tld_candidates(registrable_domain)
		.iter()
		.find_map(|tld| rdap_registry_base(tld))
}

/// `nicHeuristicBase`: `https://rdap.nic.<tld>/` for a single-label TLD.
pub fn nic_heuristic_base(registrable_domain: &str) -> Option<String> {
	let tld = rdap_tld_candidates(registrable_domain).pop()?;
	if tld.contains('.') {
		return None;
	}
	Some(format!("https://rdap.nic.{tld}/"))
}

/// `bootstrapBaseForDomain`.
pub fn bootstrap_base_for_domain(
	registrable_domain: &str,
	bootstrap: &HashMap<String, String>,
) -> Option<String> {
	rdap_tld_candidates(registrable_domain)
		.iter()
		.find_map(|tld| bootstrap.get(tld).filter(|b| !b.is_empty()).cloned())
}

/// `rdapEndpointsForDomain`: the catalog base, the IANA bootstrap base, the
/// `rdap.nic.<tld>` guess when neither exists, then `rdap.org`, deduplicated.
pub fn rdap_endpoints_for_domain(
	registrable_domain: &str,
	bootstrap: Option<&HashMap<String, String>>,
) -> Vec<String> {
	let domain = registrable_domain.to_lowercase();
	let mut urls: Vec<String> = Vec::new();
	let push = |urls: &mut Vec<String>, base: Option<String>| {
		let Some(base) = base else {
			return;
		};
		let url = join_rdap_domain_url(&base, &domain);
		if !urls.contains(&url) {
			urls.push(url);
		}
	};
	push(&mut urls, catalog_base_for_domain(&domain));
	if let Some(bootstrap) = bootstrap {
		push(&mut urls, bootstrap_base_for_domain(&domain, bootstrap));
	}
	if urls.is_empty() {
		push(&mut urls, nic_heuristic_base(&domain));
	}
	push(&mut urls, Some("https://rdap.org/".into()));
	urls
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn joins_bases_with_and_without_a_domain_segment() {
		assert_eq!(
			join_rdap_domain_url("https://rdap.nic.fr/domain/", "Example.FR"),
			"https://rdap.nic.fr/domain/example.fr"
		);
		assert_eq!(
			join_rdap_domain_url(" https://rdap.org/ ", "example.com"),
			"https://rdap.org/domain/example.com"
		);
		assert_eq!(
			join_rdap_domain_url("https://x.test/rdap/DOMAIN//", "a.b"),
			"https://x.test/rdap/DOMAIN/a.b"
		);
		assert_eq!(
			join_rdap_domain_url("https://x.test/", "bücher.de"),
			"https://x.test/domain/b%C3%BCcher.de"
		);
	}

	#[test]
	fn tld_candidates_are_suffix_then_last_label() {
		assert_eq!(rdap_tld_candidates("example.co.uk"), vec!["co.uk", "uk"]);
		assert_eq!(rdap_tld_candidates("Example.COM"), vec!["com"]);
	}

	#[test]
	fn endpoints_use_the_catalog_first() {
		assert_eq!(
			rdap_endpoints_for_domain("example.io", None),
			vec![
				"https://rdap.identitydigital.services/rdap/domain/example.io",
				"https://rdap.org/domain/example.io",
			]
		);
		assert_eq!(
			rdap_endpoints_for_domain("example.co.uk", None),
			vec![
				"https://rdap.nominet.uk/uk/domain/example.co.uk",
				"https://rdap.org/domain/example.co.uk",
			]
		);
		assert_eq!(
			rdap_endpoints_for_domain("shop.pw", None),
			vec![
				"https://rdap.centralnic.com/pw/domain/shop.pw",
				"https://rdap.org/domain/shop.pw",
			]
		);
	}

	#[test]
	fn endpoints_add_the_bootstrap_and_dedupe() {
		let bootstrap = HashMap::from([
			(
				"com".to_string(),
				"https://rdap.verisign.com/com/v1/".to_string(),
			),
			(
				"io".to_string(),
				"https://rdap.identitydigital.services/rdap/".to_string(),
			),
		]);
		assert_eq!(
			rdap_endpoints_for_domain("example.com", Some(&bootstrap)),
			vec![
				"https://rdap.verisign.com/com/v1/domain/example.com",
				"https://rdap.org/domain/example.com",
			]
		);
		// Catalog and bootstrap resolve to the same URL: listed once.
		assert_eq!(
			rdap_endpoints_for_domain("example.io", Some(&bootstrap)),
			vec![
				"https://rdap.identitydigital.services/rdap/domain/example.io",
				"https://rdap.org/domain/example.io",
			]
		);
	}

	#[test]
	fn endpoints_fall_back_to_the_nic_heuristic() {
		assert_eq!(
			rdap_endpoints_for_domain("example.com", Some(&HashMap::new())),
			vec![
				"https://rdap.nic.com/domain/example.com",
				"https://rdap.org/domain/example.com",
			]
		);
		assert_eq!(
			nic_heuristic_base("example.co.uk"),
			Some("https://rdap.nic.uk/".into())
		);
	}
}
