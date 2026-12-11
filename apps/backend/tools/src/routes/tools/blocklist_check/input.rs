//! What to check (`blocklist-input.ts`): the target as typed, and for a
//! domain the IPs that send or receive its mail (SPF `ip4:`/`ip6:`, the top
//! MX host, the web A records). Target DNS goes through the public resolver,
//! which drops private answers, with the TS 1.5 s deadline per lookup.

use std::{
	future::Future,
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
	time::Duration,
};

use reloop_dns::{DnsResolver, Lookup, MxRecord};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::routes::tools::spam_check::js::{is_ws, trim};

pub const RESOLVE_TIMEOUT: Duration = Duration::from_millis(1500);
/// `redirect=` hops followed (TS had no bound; a redirect loop between two
/// domains never ended).
const MAX_SPF_REDIRECTS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
	Domain,
	Ip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IpVersion {
	Ipv4,
	Ipv6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IpSource {
	Input,
	Spf,
	Mx,
	A,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CheckedIp {
	pub ip: String,
	pub source: IpSource,
	pub version: IpVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTarget {
	pub target: String,
	pub input_type: InputType,
	pub ip_version: Option<IpVersion>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpfExtraction {
	pub ips: Vec<String>,
	pub includes: Vec<String>,
	pub ranges: Vec<String>,
}

fn is_ipv4(s: &str) -> bool {
	s.parse::<Ipv4Addr>().is_ok()
}

fn is_ipv6(s: &str) -> bool {
	s.parse::<Ipv6Addr>().is_ok()
}

pub fn ip_version_of(ip: &str) -> IpVersion {
	if is_ipv6(ip) {
		IpVersion::Ipv6
	} else {
		IpVersion::Ipv4
	}
}

/// `isPrivateOrReservedIpv4` (the note shown for such inputs). The RFC 5782
/// test addresses 127.0.0.1 and 127.0.0.2 are not "private" here.
pub fn is_private_or_reserved_ipv4(ip: &str) -> bool {
	let Ok(v4) = ip.parse::<Ipv4Addr>() else {
		return false;
	};
	if ip == "127.0.0.1" || ip == "127.0.0.2" {
		return false;
	}
	let [a, b, c, _] = v4.octets();
	a == 10
		|| a == 127
		|| (a == 169 && b == 254)
		|| (a == 192 && b == 168)
		|| (a == 172 && (16..=31).contains(&b))
		|| a == 0
		|| (a == 100 && (64..=129).contains(&b))
		|| (a == 198 && b == 51 && c == 100)
		|| (a == 203 && b == 0 && c == 113)
		|| (a == 192 && b == 0 && c == 2)
}

fn strip_port(s: &str) -> Option<&str> {
	let (host, port) = s.rsplit_once(':')?;
	(!port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())).then_some(host)
}

/// `normalizeTarget`: URL, mailbox, port and bracket noise removed.
pub fn normalize_target(raw: &str) -> String {
	let mut cleaned = trim(raw).to_lowercase();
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

	// /^\[([^\]]+)\](?::\d+)?$/
	if let Some(rest) = cleaned.strip_prefix('[')
		&& let Some(close) = rest.find(']')
		&& close > 0
	{
		let tail = &rest[close + 1..];
		let port_ok = tail.is_empty()
			|| tail
				.strip_prefix(':')
				.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
		if port_ok {
			return rest[..close].to_string();
		}
	}

	// /^\d{1,3}(?:\.\d{1,3}){3}:\d+$/
	if let Some(host) = strip_port(&cleaned) {
		let octets: Vec<&str> = host.split('.').collect();
		if octets.len() == 4
			&& octets
				.iter()
				.all(|o| (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit()))
		{
			return host.to_string();
		}
	}

	// /^[a-z0-9.-]+:\d+$/i, not for IPv6
	if !is_ipv6(&cleaned)
		&& !cleaned.contains("::")
		&& let Some(host) = strip_port(&cleaned)
		&& !host.is_empty()
		&& host
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
	{
		return host.to_string();
	}
	cleaned
}

/// `url.domainToASCII(s) || s`.
fn domain_to_ascii(s: &str) -> String {
	match idna::domain_to_ascii_cow(s.as_bytes(), idna::AsciiDenyList::URL) {
		Ok(ascii) if !ascii.is_empty() => ascii.into_owned(),
		_ => s.to_string(),
	}
}

/// `parseTarget`.
pub fn parse_target(raw: &str) -> ParsedTarget {
	let target = normalize_target(raw);
	if is_ipv4(&target) {
		return ParsedTarget {
			target,
			input_type: InputType::Ip,
			ip_version: Some(IpVersion::Ipv4),
		};
	}
	if is_ipv6(&target) {
		return ParsedTarget {
			target,
			input_type: InputType::Ip,
			ip_version: Some(IpVersion::Ipv6),
		};
	}
	ParsedTarget {
		target: domain_to_ascii(&target),
		input_type: InputType::Domain,
		ip_version: None,
	}
}

/// `isPlausibleDomain` (blocklist flavour: any of `[a-z0-9._-]`, one dot).
pub fn is_plausible_domain(domain: &str) -> bool {
	!domain.is_empty()
		&& domain.len() <= 253
		&& domain.contains('.')
		&& !domain.chars().any(is_ws)
		&& domain
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `extractSpfMechanisms`: `ip4:`/`ip6:` singles and ranges, `include:`s
/// (not followed: shared ESP ranges are not "your" IPs) and `redirect=`.
pub fn extract_spf(record: &str) -> SpfExtraction {
	let mut out = SpfExtraction::default();
	let mut redirect = None;
	for token in trim(record).split(is_ws) {
		let value = token.strip_prefix(['+', '?', '~', '-']).unwrap_or(token);
		if let Some(target) = value.strip_prefix("redirect=") {
			redirect = Some(target.to_string());
		} else if let Some(include) = value.strip_prefix("include:") {
			out.includes.push(include.to_string());
		} else if let Some(spec) = value.strip_prefix("ip4:") {
			if spec.contains('/') && !spec.ends_with("/32") {
				out.ranges.push(spec.to_string());
			} else {
				let ip = spec.strip_suffix("/32").unwrap_or(spec);
				if is_ipv4(ip) {
					out.ips.push(ip.to_string());
				}
			}
		} else if let Some(spec) = value.strip_prefix("ip6:") {
			if spec.contains('/') && !spec.ends_with("/128") {
				out.ranges.push(spec.to_string());
			} else {
				let ip = spec.strip_suffix("/128").unwrap_or(spec);
				if is_ipv6(ip) {
					out.ips.push(ip.to_string());
				}
			}
		}
	}
	if let Some(redirect) = redirect {
		out.includes.push(format!("redirect:{redirect}"));
	}
	out
}

/// `/^v=spf1(?:\s|$)/i` over each record's joined strings.
fn find_spf_record(records: &[Vec<String>]) -> Option<String> {
	records.iter().find_map(|chunks| {
		let joined = trim(&chunks.concat()).to_string();
		let head = joined.get(..6)?;
		let rest = &joined[6..];
		(head.eq_ignore_ascii_case("v=spf1") && rest.chars().next().is_none_or(is_ws))
			.then_some(joined)
	})
}

/// The DNS the target resolution needs (public resolver in production).
pub trait TargetDns: Sync {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send;
	fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send;
	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send;
	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send;
}

impl TargetDns for DnsResolver {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		self.txt_chunks(name)
	}

	fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send {
		DnsResolver::mx(self, name)
	}

	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send {
		DnsResolver::a(self, name)
	}

	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send {
		DnsResolver::ptr(self, ip)
	}
}

/// `lookupSpf`: the domain's SPF singles, ranges and includes, following
/// `redirect=` (bounded). Any DNS failure is "nothing found".
pub async fn lookup_spf<D: TargetDns>(dns: &D, domain: &str) -> SpfExtraction {
	let mut current = domain.to_string();
	let mut merged = SpfExtraction::default();
	for _ in 0..=MAX_SPF_REDIRECTS {
		let Some(record) = find_spf_record(dns.txt(&current).await.as_slice()) else {
			return merged;
		};
		let extracted = extract_spf(&record);
		let redirect = extracted
			.includes
			.iter()
			.find_map(|item| item.strip_prefix("redirect:"))
			.map(str::to_string);
		merged.ips.extend(extracted.ips.iter().cloned());
		merged.ranges.extend(extracted.ranges.iter().cloned());
		match redirect.filter(|target| !target.is_empty() && *target != current) {
			Some(target) => {
				merged.includes.extend(
					extracted
						.includes
						.into_iter()
						.filter(|item| !item.starts_with("redirect:")),
				);
				current = target;
			}
			None => {
				merged.includes.extend(extracted.includes);
				return merged;
			}
		}
	}
	merged
}

/// `reverseHostname`: the first PTR name, if any.
pub async fn reverse_hostname<D: TargetDns>(dns: &D, ip: &str) -> Option<String> {
	let ip: IpAddr = ip.parse().ok()?;
	dns.ptr(ip).await.records().into_iter().next()
}

/// `resolveDomainMxIps`: up to 3 public A records of the best MX host.
pub async fn mx_ips<D: TargetDns>(dns: &D, domain: &str) -> Vec<String> {
	let mut records = dns.mx(domain).await.records();
	// Stable, like `Array#sort`.
	records.sort_by_key(|r| r.priority);
	let Some(top) = records.first().filter(|r| !r.exchange.is_empty()) else {
		return Vec::new();
	};
	dns.a(&top.exchange)
		.await
		.records()
		.iter()
		.take(3)
		.map(Ipv4Addr::to_string)
		.collect()
}

/// `resolveDomainWebIps`: up to 2 public A records of the domain.
pub async fn web_ips<D: TargetDns>(dns: &D, domain: &str) -> Vec<String> {
	dns.a(domain)
		.await
		.records()
		.iter()
		.take(2)
		.map(Ipv4Addr::to_string)
		.collect()
}

#[cfg(test)]
pub mod tests {
	use std::collections::HashMap;

	use super::*;

	#[derive(Default)]
	pub struct FakeTargetDns {
		pub txt: HashMap<String, Vec<Vec<String>>>,
		pub mx: HashMap<String, Vec<MxRecord>>,
		pub a: HashMap<String, Vec<Ipv4Addr>>,
		pub ptr: HashMap<IpAddr, Vec<String>>,
	}

	fn answer<T: Clone>(found: Option<&Vec<T>>) -> Lookup<T> {
		match found {
			Some(records) if !records.is_empty() => Lookup::Answer(records.clone()),
			_ => Lookup::NxDomain,
		}
	}

	impl TargetDns for FakeTargetDns {
		fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
			let found = answer(self.txt.get(name));
			async move { found }
		}
		fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send {
			let found = answer(self.mx.get(name));
			async move { found }
		}
		fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send {
			let found = answer(self.a.get(name));
			async move { found }
		}
		fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send {
			let found = answer(self.ptr.get(&ip));
			async move { found }
		}
	}

	#[test]
	fn parses_targets() {
		assert_eq!(
			parse_target("192.0.2.1"),
			ParsedTarget {
				target: "192.0.2.1".into(),
				input_type: InputType::Ip,
				ip_version: Some(IpVersion::Ipv4)
			}
		);
		let v6 = parse_target("2001:db8::1");
		assert_eq!(
			(v6.input_type, v6.ip_version),
			(InputType::Ip, Some(IpVersion::Ipv6))
		);
		let url = parse_target("https://Example.com/path");
		assert_eq!(
			(url.target.as_str(), url.input_type),
			("example.com", InputType::Domain)
		);
		assert_eq!(parse_target("münchen.de").target, "xn--mnchen-3ya.de");
	}

	#[test]
	fn strips_ports_and_brackets() {
		assert_eq!(normalize_target("192.0.2.1:25"), "192.0.2.1");
		assert_eq!(normalize_target("[2001:db8::1]"), "2001:db8::1");
		assert_eq!(normalize_target("[2001:db8::1]:25"), "2001:db8::1");
		assert_eq!(normalize_target("mail.example.com:25"), "mail.example.com");
		assert_eq!(
			normalize_target(" user@Mail.Example.com. "),
			"mail.example.com"
		);
		assert_eq!(normalize_target("2001:db8::1"), "2001:db8::1");
	}

	#[test]
	fn plausible_domains() {
		assert!(is_plausible_domain("example.com"));
		assert!(is_plausible_domain("_dmarc.example.com"));
		assert!(!is_plausible_domain("notadomain"));
		assert!(!is_plausible_domain("a b.com"));
		assert!(!is_plausible_domain("ex!ample.com"));
	}

	#[test]
	fn extracts_spf_mechanisms() {
		let result =
			extract_spf("v=spf1 ip4:203.0.113.5 ip6:2001:db8::a include:_spf.google.com -all");
		assert_eq!(result.ips, ["203.0.113.5", "2001:db8::a"]);
		assert_eq!(result.includes, ["_spf.google.com"]);
		assert!(result.ranges.is_empty());
		let result = extract_spf(
			"v=spf1 ip4:203.0.113.0/24 +ip4:198.51.100.7/32 ip6:2001:db8::/32 redirect=_spf.x.com",
		);
		assert_eq!(result.ips, ["198.51.100.7"]);
		assert_eq!(result.ranges, ["203.0.113.0/24", "2001:db8::/32"]);
		assert_eq!(result.includes, ["redirect:_spf.x.com"]);
		// Mechanism names are case-sensitive in the TS parser.
		assert!(extract_spf("v=spf1 IP4:1.2.3.4").ips.is_empty());
	}

	fn txt(record: &str) -> Vec<Vec<String>> {
		vec![vec![record.to_string()]]
	}

	#[tokio::test]
	async fn follows_spf_redirects_with_a_bound() {
		let mut dns = FakeTargetDns::default();
		dns.txt.insert(
			"a.com".into(),
			txt("v=spf1 ip4:1.1.1.1 include:x.com redirect=b.com"),
		);
		dns.txt
			.insert("b.com".into(), txt("v=spf1 ip4:2.2.2.2 include:y.com"));
		let spf = lookup_spf(&dns, "a.com").await;
		assert_eq!(spf.ips, ["1.1.1.1", "2.2.2.2"]);
		assert_eq!(spf.includes, ["x.com", "y.com"]);

		// A loop between two domains ends.
		dns.txt
			.insert("b.com".into(), txt("v=spf1 ip4:2.2.2.2 redirect=a.com"));
		let spf = lookup_spf(&dns, "a.com").await;
		assert!(spf.ips.len() > 2 && spf.ips.len() <= 2 * (MAX_SPF_REDIRECTS + 1));

		// Not an SPF record: nothing.
		dns.txt.insert("c.com".into(), txt("v=spf10 ip4:3.3.3.3"));
		assert_eq!(lookup_spf(&dns, "c.com").await, SpfExtraction::default());
	}

	#[tokio::test]
	async fn resolves_mx_and_web_ips() {
		let mut dns = FakeTargetDns::default();
		dns.mx.insert(
			"x.com".into(),
			vec![
				MxRecord {
					exchange: "backup.x.com".into(),
					priority: 20,
				},
				MxRecord {
					exchange: "mx.x.com".into(),
					priority: 10,
				},
			],
		);
		dns.a.insert(
			"mx.x.com".into(),
			(1..=5).map(|i| Ipv4Addr::new(192, 0, 2, i)).collect(),
		);
		dns.a.insert(
			"x.com".into(),
			(1..=5).map(|i| Ipv4Addr::new(198, 51, 100, i)).collect(),
		);
		assert_eq!(
			mx_ips(&dns, "x.com").await,
			["192.0.2.1", "192.0.2.2", "192.0.2.3"]
		);
		assert_eq!(
			web_ips(&dns, "x.com").await,
			["198.51.100.1", "198.51.100.2"]
		);
		assert!(mx_ips(&dns, "none.com").await.is_empty());
	}
}
