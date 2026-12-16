//! Public suffixes and registrable domains exactly as `tldts` 7.4.11
//! computes them (IPs detected, hostnames validated): `getPublicSuffix` and
//! `getDomain`, with the default options (ICANN section only) or with
//! `allowPrivateDomains: true` ([`registrable_domain_with`]).
//!
//! Copied from the tools service (`lookalike_watch/psl.rs`, which keeps its
//! own copy) with the private section added, so the send path, the mail
//! API's Reply-To check and the domain-age cap share one list.
//!
//! `psl.dat` is tldts 7.4.11's own trie (`tldts/src/data/trie.ts`) dumped as
//! `<R|E><flags> <rule>` lines (`R` = rules, `E` = exceptions; flag 1 =
//! ICANN, 2 = private), and [`suffix`] walks it the way tldts does, so
//! wildcard and exception handling match. Regenerate both together when
//! the TS dependency moves.

use std::{collections::HashMap, sync::LazyLock};

const DATA: &str = include_str!("psl.dat");
const ICANN: u8 = 1;
const PRIVATE: u8 = 2;

#[derive(Default)]
struct Node {
	flags: u8,
	children: HashMap<&'static str, usize>,
	wildcard: Option<usize>,
}

struct Trie {
	nodes: Vec<Node>,
}

impl Trie {
	fn insert(&mut self, rule: &'static str, flags: u8) {
		let mut node = 0;
		for label in rule.rsplit('.') {
			node = match self.nodes[node].children.get(label) {
				Some(&child) => child,
				None => {
					let child = self.nodes.len();
					self.nodes.push(Node::default());
					self.nodes[node].children.insert(label, child);
					if label == "*" {
						self.nodes[node].wildcard = Some(child);
					}
					child
				}
			};
		}
		self.nodes[node].flags |= flags;
	}

	fn child(&self, node: usize, label: &str) -> Option<usize> {
		let node = &self.nodes[node];
		node.children.get(label).copied().or(node.wildcard)
	}

	/// tldts `walk`: labels right to left, recording the deepest node whose
	/// flags pass `mask`. Returns that match's label bounds.
	fn walk(&self, host: &str, mask: u8) -> Option<(usize, usize)> {
		let bytes = host.as_bytes();
		let mut node = 0;
		let mut end = host.len();
		let mut matched = None;
		for i in (0..bytes.len()).rev() {
			if bytes[i] == b'.' {
				let start = i + 1;
				let Some(child) = self.child(node, &host[start..end]) else {
					return matched;
				};
				node = child;
				if self.nodes[node].flags & mask != 0 {
					matched = Some((start, end));
				}
				end = i;
			}
		}
		if let Some(child) = self.child(node, &host[..end])
			&& self.nodes[child].flags & mask != 0
		{
			matched = Some((0, end));
		}
		matched
	}
}

struct Psl {
	rules: Trie,
	exceptions: Trie,
}

static PSL: LazyLock<Psl> = LazyLock::new(|| {
	let mut rules = Trie {
		nodes: vec![Node::default()],
	};
	let mut exceptions = Trie {
		nodes: vec![Node::default()],
	};
	for line in DATA.lines() {
		let Some((head, rule)) = line.split_once(' ') else {
			continue;
		};
		let (tree, flags) = head.split_at(1);
		let Ok(flags) = flags.parse::<u8>() else {
			continue;
		};
		match tree {
			"R" => rules.insert(rule, flags),
			"E" => exceptions.insert(rule, flags),
			_ => {}
		}
	}
	Psl { rules, exceptions }
});

/// tldts `fastPathLookup` for the most common suffixes.
fn fast_path(host: &str) -> Option<&'static str> {
	if host.len() <= 3 {
		return None;
	}
	[".com", ".org", ".edu", ".gov", ".net"]
		.into_iter()
		.find(|suffix| host.ends_with(suffix))
		.map(|suffix| &suffix[1..])
		.or_else(|| host.ends_with(".de").then_some("de"))
}

/// The public suffix of a valid hostname (`suffixLookup`). The fast path
/// only applies without `allowPrivateDomains`, as in tldts.
fn suffix(host: &str, allow_private: bool) -> &str {
	if !allow_private && let Some(fast) = fast_path(host) {
		return &host[host.len() - fast.len()..];
	}
	let mask = if allow_private {
		ICANN | PRIVATE
	} else {
		ICANN
	};
	if let Some((_, end)) = PSL.exceptions.walk(host, mask) {
		return host.get(end + 1..).unwrap_or_default();
	}
	if let Some((start, _)) = PSL.rules.walk(host, mask) {
		return &host[start..];
	}
	host.rfind('.').map_or(host, |dot| &host[dot + 1..])
}

/// tldts `isValidHostname` (structure only).
pub fn is_valid_hostname(host: &str) -> bool {
	let units: Vec<u16> = host.encode_utf16().collect();
	let valid = |c: u16| (97..=122).contains(&c) || (48..=57).contains(&c) || c > 127;
	if units.is_empty() || units.len() > 255 {
		return false;
	}
	let first = units[0];
	if !valid(first) && first != u16::from(b'.') && first != u16::from(b'_') {
		return false;
	}
	let mut last_dot: isize = -1;
	let mut last: u16 = 0xffff;
	for (i, &c) in units.iter().enumerate() {
		if c == u16::from(b'.') {
			if i as isize - last_dot > 64 || last == u16::from(b'.') || last == u16::from(b'-') {
				return false;
			}
			last_dot = i as isize;
		} else if !(valid(c) || c == u16::from(b'-') || c == u16::from(b'_'))
			|| (c == u16::from(b'-') && last == u16::from(b'.'))
		{
			return false;
		}
		last = c;
	}
	units.len() as isize - last_dot - 1 <= 63 && last != u16::from(b'-')
}

/// tldts `isIp` (probable IPv4 / IPv6 shapes).
fn is_ip(host: &str) -> bool {
	let bytes = host.as_bytes();
	let ipv4 = (7..=15).contains(&bytes.len())
		&& bytes.iter().all(|b| b.is_ascii_digit() || *b == b'.')
		&& bytes.iter().filter(|b| **b == b'.').count() == 3
		&& bytes[0] != b'.'
		&& bytes[bytes.len() - 1] != b'.';
	if ipv4 {
		return true;
	}
	if bytes.len() < 3 {
		return false;
	}
	let start = usize::from(bytes[0] == b'[');
	let end = bytes.len() - usize::from(bytes[bytes.len() - 1] == b']');
	if end < start || end - start > 39 {
		return false;
	}
	let inner = &bytes[start..end];
	inner.iter().all(|b| *b == b':' || b.is_ascii_hexdigit()) && inner.contains(&b':')
}

/// The hostname tldts would extract from already-cleaned input: the input
/// itself when it is a valid hostname, else the part after any `user@`,
/// without a `:port` and trailing dots, lowercased and validated. (tldts'
/// full URL parser also handles schemes and paths, which
/// `cleanDomainInput` has already removed.) `None` for IPs and invalid hosts.
fn hostname(input: &str) -> Option<String> {
	let host = if is_valid_hostname(input) {
		let stripped = strip_trailing_dots(input);
		if stripped.len() != input.len() && !is_valid_hostname(stripped) {
			return None;
		}
		stripped.to_string()
	} else {
		let trimmed = input.trim_matches(|c: char| c <= ' ');
		let authority = trimmed
			.find(['/', '\\', '?', '#'])
			.map_or(trimmed, |cut| &trimmed[..cut]);
		let host = authority
			.rfind('@')
			.map_or(authority, |at| &authority[at + 1..]);
		let host = match host.rsplit_once(':') {
			Some((name, port))
				if !host.starts_with('[') && port.bytes().all(|b| b.is_ascii_digit()) =>
			{
				name
			}
			_ => host,
		};
		let host = strip_trailing_dots(host).to_lowercase();
		if !is_ip(&host) && !is_valid_hostname(&host) {
			return None;
		}
		host
	};
	(!is_ip(&host)).then_some(host)
}

/// Trailing dots off, keeping at least one character (as tldts).
fn strip_trailing_dots(host: &str) -> &str {
	let mut end = host.len();
	while end > 1 && host.as_bytes()[end - 1] == b'.' {
		end -= 1;
	}
	&host[..end]
}

/// `getPublicSuffix(input)`.
pub fn public_suffix(input: &str) -> Option<String> {
	public_suffix_with(input, false)
}

/// `getPublicSuffix(input, { allowPrivateDomains })`.
pub fn public_suffix_with(input: &str, allow_private: bool) -> Option<String> {
	let host = hostname(input)?;
	Some(suffix(&host, allow_private).to_string())
}

/// `getDomain(input)`: the registrable domain, `None` when the host is
/// itself a public suffix (or not a valid hostname).
pub fn registrable_domain(input: &str) -> Option<String> {
	registrable_domain_with(input, false)
}

/// Whether the last label of `input` is a TLD on the list (tldts treats
/// unknown TLDs as one-label suffixes, so [`public_suffix`] can't tell).
pub fn has_known_tld(input: &str) -> bool {
	let Some(host) = hostname(input) else {
		return false;
	};
	let tld = host.rsplit('.').next().unwrap_or_default();
	!tld.is_empty() && PSL.rules.nodes[0].children.contains_key(tld)
}

/// `getDomain(input, { allowPrivateDomains })`.
pub fn registrable_domain_with(input: &str, allow_private: bool) -> Option<String> {
	let host = hostname(input)?;
	let suffix = suffix(&host, allow_private);
	let leading_dots = host.bytes().take_while(|b| *b == b'.').count();
	if suffix.len() == host.len() - leading_dots {
		return None;
	}
	// `hostname.lastIndexOf('.', hostname.length - suffix.length - 2)`; a
	// negative start only looks at index 0.
	let before = host.len() as isize - suffix.len() as isize - 2;
	let dot = if before < 0 {
		host.starts_with('.').then_some(0)
	} else {
		host[..=before as usize].rfind('.')
	};
	Some(match dot {
		Some(dot) => host[dot + 1..].to_string(),
		None => host,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Recorded from tldts 7.4.11 (`getDomain`, `getPublicSuffix`).
	#[test]
	fn matches_tldts() {
		let cases: &[(&str, Option<&str>, Option<&str>)] = &[
			("acme.com", Some("acme.com"), Some("com")),
			("sub.acme.co.uk", Some("acme.co.uk"), Some("co.uk")),
			("www.ck", Some("www.ck"), Some("ck")),
			("foo.www.ck", Some("www.ck"), Some("ck")),
			("a.b.ck", Some("a.b.ck"), Some("b.ck")),
			(
				"foo.bar.unknowntld",
				Some("bar.unknowntld"),
				Some("unknowntld"),
			),
			("foo.blogspot.com", Some("blogspot.com"), Some("com")),
			(
				"x.city.kawasaki.jp",
				Some("city.kawasaki.jp"),
				Some("kawasaki.jp"),
			),
			(
				"x.y.kawasaki.jp",
				Some("x.y.kawasaki.jp"),
				Some("y.kawasaki.jp"),
			),
			("kawasaki.jp", Some("kawasaki.jp"), Some("jp")),
			("co.uk", None, Some("co.uk")),
			("localhost", None, Some("localhost")),
			("acme", None, Some("acme")),
			("a b.com", None, None),
			("user@acme.com", Some("acme.com"), Some("com")),
			("acme.com:8080", Some("acme.com"), Some("com")),
			("xn--3e0b707e", None, Some("xn--3e0b707e")),
			(
				"foo.xn--3e0b707e",
				Some("foo.xn--3e0b707e"),
				Some("xn--3e0b707e"),
			),
			("-bad.com", None, None),
			("a..b.com", None, None),
			("_dmarc.acme.com", Some("acme.com"), Some("com")),
			("acme.de", Some("acme.de"), Some("de")),
			("example.github.io", Some("github.io"), Some("io")),
			("foo.s3.amazonaws.com", Some("amazonaws.com"), Some("com")),
			("x.com.au", Some("x.com.au"), Some("com.au")),
			("1.2.3.4", None, None),
			("[::1]", None, None),
			("acme.com.", Some("acme.com"), Some("com")),
			("abc.def.ghi.co.jp", Some("ghi.co.jp"), Some("co.jp")),
			("ab.ck", None, Some("ab.ck")),
			("x.ab.ck", Some("x.ab.ck"), Some("ab.ck")),
			(".acme.com", Some("acme.com"), Some("com")),
			("a.b.c.d.e.f.uk", Some("f.uk"), Some("uk")),
			(
				"test.pvt.k12.ma.us",
				Some("test.pvt.k12.ma.us"),
				Some("pvt.k12.ma.us"),
			),
			(
				"x.test.pvt.k12.ma.us",
				Some("test.pvt.k12.ma.us"),
				Some("pvt.k12.ma.us"),
			),
			("UPPER.Com", Some("upper.com"), Some("com")),
			("x.git-pages.rit.edu", Some("rit.edu"), Some("edu")),
		];
		for (input, domain, suffix) in cases {
			assert_eq!(
				registrable_domain(input).as_deref(),
				*domain,
				"getDomain({input})"
			);
			assert_eq!(
				public_suffix(input).as_deref(),
				*suffix,
				"getPublicSuffix({input})"
			);
		}
	}

	/// `getDomain(input, { allowPrivateDomains: true })` (outbound-guard's
	/// `registrableDomain`).
	#[test]
	fn private_domains() {
		let cases: &[(&str, Option<&str>)] = &[
			("a.github.io", Some("a.github.io")),
			("b.github.io", Some("b.github.io")),
			("x.a.github.io", Some("a.github.io")),
			("send.example.com", Some("example.com")),
			("foo.blogspot.com", Some("foo.blogspot.com")),
			("a.workers.dev", Some("a.workers.dev")),
			("github.io", None),
			("sub.acme.co.uk", Some("acme.co.uk")),
		];
		for (input, domain) in cases {
			assert_eq!(
				registrable_domain_with(input, true).as_deref(),
				*domain,
				"getDomain({input}, private)"
			);
		}
		assert_eq!(
			public_suffix_with("a.github.io", true).as_deref(),
			Some("github.io")
		);
	}
}
