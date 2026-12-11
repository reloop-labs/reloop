//! Name helpers: input normalization (`tools/src/lib/domain.ts`), zone
//! candidates (`@reloop/dns/authoritative`), reverse-lookup names and the
//! resolver list parser (`@reloop/dns/resolver`).

use std::net::IpAddr;

/// Public recursive resolvers the tools query (Cloudflare, Google).
pub const PUBLIC_RESOLVERS: &[&str] = &["1.1.1.1", "1.0.0.1", "8.8.8.8", "8.8.4.4"];

/// `@reloop/dns` `DEFAULT_DNS_RESOLVERS` (the domain service's default).
pub const DEFAULT_DNS_RESOLVERS: &[&str] = &["8.8.8.8", "8.8.4.4"];

/// `parseResolvers`: a comma-separated list of resolver IPs. Entries that
/// are not IP addresses are dropped (Node's `setServers` threw and fell back
/// to the defaults; dropping only the bad entry keeps the good ones). Falls
/// back to `fallback` when nothing valid is left.
pub fn parse_resolvers(value: Option<&str>, fallback: &[&str]) -> Vec<IpAddr> {
	let parsed: Vec<IpAddr> = value
		.unwrap_or_default()
		.split(',')
		.filter_map(|server| server.trim().parse().ok())
		.collect();
	if parsed.is_empty() {
		fallback.iter().filter_map(|s| s.parse().ok()).collect()
	} else {
		parsed
	}
}

/// `normalizeDomain`: turns what people paste (`https://Example.com/path`,
/// `user@example.com`, `example.com:443`, `example.com.`) into a lowercase
/// ASCII domain. IDNs become punycode; when conversion fails the cleaned
/// input is returned unchanged, as in TypeScript.
pub fn normalize_domain(raw: &str) -> String {
	let mut cleaned = raw.trim().to_lowercase();
	for scheme in ["http://", "https://"] {
		if let Some(rest) = cleaned.strip_prefix(scheme) {
			cleaned = rest.to_string();
			break;
		}
	}
	if let Some(cut) = cleaned.find(['/', '?', '#']) {
		cleaned.truncate(cut);
	}
	if cleaned.ends_with('.') {
		cleaned.pop();
	}
	if let Some(at) = cleaned.rfind('@') {
		cleaned = cleaned[at + 1..].to_string();
	}
	// `host:port` → `host` (not IPv6 literals).
	if !cleaned.contains("::")
		&& let Some((host, port)) = cleaned.rsplit_once(':')
		&& !host.is_empty()
		&& !port.is_empty()
		&& port.bytes().all(|b| b.is_ascii_digit())
		&& host
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
	{
		cleaned.truncate(host.len());
	}
	match idna::domain_to_ascii(&cleaned) {
		Ok(ascii) if !ascii.is_empty() => ascii,
		_ => cleaned,
	}
}

/// `^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$`, case-insensitive.
fn is_ldh_label(label: &str) -> bool {
	let bytes = label.as_bytes();
	!bytes.is_empty()
		&& bytes[0].is_ascii_alphanumeric()
		&& bytes[bytes.len() - 1].is_ascii_alphanumeric()
		&& bytes
			.iter()
			.all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// `isPlausibleDomain`: at least two LDH labels of 1-63 characters, at most
/// 253 in total. Rejects IP-less junk before any DNS is spent on it.
pub fn is_plausible_domain(domain: &str) -> bool {
	if domain.is_empty() || domain.len() > 253 || domain.chars().any(char::is_whitespace) {
		return false;
	}
	if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
		return false;
	}
	let labels: Vec<&str> = domain.split('.').collect();
	labels.len() >= 2 && labels.iter().all(|l| l.len() <= 63 && is_ldh_label(l))
}

/// `isPlausibleSelector`: one LDH label (a DKIM selector).
pub fn is_plausible_selector(selector: &str) -> bool {
	selector.len() <= 63 && is_ldh_label(selector)
}

/// `candidateZones`: parent names to try as the zone, nearest first,
/// excluding the bare TLD.
pub fn candidate_zones(name: &str) -> Vec<String> {
	let lowered = name.trim().to_lowercase();
	let labels: Vec<&str> = lowered
		.trim_end_matches('.')
		.split('.')
		.filter(|l| !l.is_empty())
		.collect();
	(0..labels.len().saturating_sub(1))
		.map(|i| labels[i..].join("."))
		.collect()
}

/// The reverse-lookup name for `ip`: `4.3.2.1.in-addr.arpa` or the nibble
/// form under `ip6.arpa`. Without a trailing dot.
pub fn reverse_name(ip: IpAddr) -> String {
	match ip {
		IpAddr::V4(v4) => {
			let [a, b, c, d] = v4.octets();
			format!("{d}.{c}.{b}.{a}.in-addr.arpa")
		}
		IpAddr::V6(v6) => {
			let mut out = String::with_capacity(72);
			for byte in v6.octets().iter().rev() {
				for nibble in [byte & 0x0f, byte >> 4] {
					out.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
					out.push('.');
				}
			}
			out.push_str("ip6.arpa");
			out
		}
	}
}

/// `reverseIpv4` for DNSBL queries: `192.0.2.1` → `1.2.0.192`. `None` unless
/// `ip` is canonical dotted-quad IPv4.
pub fn reverse_ipv4(ip: &str) -> Option<String> {
	let v4: std::net::Ipv4Addr = ip.parse().ok()?;
	let [a, b, c, d] = v4.octets();
	Some(format!("{d}.{c}.{b}.{a}"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parse_resolvers_matches_reloop_dns() {
		let ips =
			|list: &[&str]| -> Vec<IpAddr> { list.iter().map(|s| s.parse().unwrap()).collect() };
		assert_eq!(
			parse_resolvers(Some("1.1.1.1, 9.9.9.9 ,8.8.8.8"), DEFAULT_DNS_RESOLVERS),
			ips(&["1.1.1.1", "9.9.9.9", "8.8.8.8"])
		);
		for value in [
			None,
			Some(""),
			Some("   "),
			Some(","),
			Some(" , , "),
			Some("not-an-ip"),
		] {
			assert_eq!(
				parse_resolvers(value, DEFAULT_DNS_RESOLVERS),
				ips(DEFAULT_DNS_RESOLVERS),
				"{value:?}"
			);
		}
		assert_eq!(
			parse_resolvers(Some("10.0.0.53"), DEFAULT_DNS_RESOLVERS),
			ips(&["10.0.0.53"])
		);
	}

	#[test]
	fn normalize_domain_cleans_pasted_input() {
		for (input, want) in [
			("https://reloop.sh/tools", "reloop.sh"),
			("HTTP://Example.COM/", "example.com"),
			("  github.com:443  ", "github.com"),
			("example.com?query=1", "example.com"),
			("domain.com.", "domain.com"),
			("user@Example.com", "example.com"),
			("münchen.de", "xn--mnchen-3ya.de"),
			("[::1]:443", "[::1]:443"),
		] {
			assert_eq!(normalize_domain(input), want, "{input}");
		}
	}

	#[test]
	fn plausibility() {
		assert!(is_plausible_domain("example.com"));
		assert!(is_plausible_domain("a-b.example.co.uk"));
		for bad in [
			"",
			"com",
			".example.com",
			"example.com.",
			"a..b",
			"-a.com",
			"a b.com",
			"_dmarc.x.com",
		] {
			assert!(!is_plausible_domain(bad), "{bad}");
		}
		assert!(!is_plausible_domain(&format!("{}.com", "a".repeat(64))));
		assert!(is_plausible_selector("google"));
		assert!(is_plausible_selector("s1-2024"));
		assert!(!is_plausible_selector("a.b"));
		assert!(!is_plausible_selector(""));
	}

	#[test]
	fn candidate_zones_matches_reloop_dns() {
		assert_eq!(
			candidate_zones("reloop._domainkey.mail.example.co.uk."),
			[
				"reloop._domainkey.mail.example.co.uk",
				"_domainkey.mail.example.co.uk",
				"mail.example.co.uk",
				"example.co.uk",
				"co.uk",
			]
		);
		assert!(candidate_zones("com").is_empty());
	}

	#[test]
	fn reverse_names() {
		assert_eq!(
			reverse_name("192.0.2.1".parse().unwrap()),
			"1.2.0.192.in-addr.arpa"
		);
		assert_eq!(
			reverse_name("2001:db8::1".parse().unwrap()),
			"1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
		);
		assert_eq!(reverse_ipv4("192.0.2.1").as_deref(), Some("1.2.0.192"));
		assert_eq!(reverse_ipv4("0x7f.1"), None);
	}
}
