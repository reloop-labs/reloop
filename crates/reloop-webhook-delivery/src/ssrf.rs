//! SSRF guard for requests to customer-controlled URLs, a port of
//! `packages/webhook-delivery/src/ssrf.ts` (`classifyIP`, `parseIPv4Literal`,
//! `resolvePublicTarget`).
//!
//! Every address is turned into raw bytes and classified, so other
//! spellings of the same host cannot slip past string checks:
//! `::ffff:7f00:1`, `64:ff9b::a9fe:a9fe`, `2002:7f00:1::`, `2130706433` and
//! `0x7f.1` are all judged by the IPv4 address they actually reach.
//!
//! IPv6 is allow-listed: only global unicast (`2000::/3`) is public, minus
//! the special-purpose blocks inside it. Anything that does not parse is
//! blocked.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// How an address may be used as an outbound target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpClass {
	/// Routable on the public internet.
	Public,
	/// Loopback, RFC 1918 or unique-local: only with `allow_private`.
	Private,
	/// Never a valid target (metadata, link-local, multicast, reserved...).
	Blocked,
	/// Not an IP address at all.
	Invalid,
}

/// The IPv4 rules, on the four address bytes.
pub fn classify_ipv4(ip: Ipv4Addr) -> IpClass {
	let [a, b, c, _] = ip.octets();
	// Private: reachable only when the caller explicitly allows it.
	if a == 10 || a == 127 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) {
		return IpClass::Private;
	}
	// Always blocked (IANA IPv4 special-purpose registry).
	let blocked = a == 0 // "this network"; 0.0.0.0 reaches localhost
		|| (a == 100 && (64..=127).contains(&b)) // CGNAT
		|| (a == 169 && b == 254) // link-local, cloud metadata
		|| (a == 192 && b == 0 && (c == 0 || c == 2)) // IETF assignments, TEST-NET-1
		|| (a == 192 && b == 88 && c == 99) // 6to4 relay anycast
		|| (a == 198 && (b == 18 || b == 19)) // benchmarking
		|| (a == 198 && b == 51 && c == 100) // TEST-NET-2
		|| (a == 203 && b == 0 && c == 113) // TEST-NET-3
		|| a >= 224; // multicast, reserved, broadcast
	if blocked {
		IpClass::Blocked
	} else {
		IpClass::Public
	}
}

/// The IPv6 rules, on the 16 address bytes.
pub fn classify_ipv6(ip: Ipv6Addr) -> IpClass {
	let b = ip.octets();
	let w = ip.segments();
	let zero_up_to = |n: usize| b[..n].iter().all(|x| *x == 0);
	let v4_at = |i: usize| classify_ipv4(Ipv4Addr::new(b[i], b[i + 1], b[i + 2], b[i + 3]));

	if zero_up_to(15) {
		// ::1 is loopback, :: is unspecified.
		return if b[15] == 1 {
			IpClass::Private
		} else {
			IpClass::Blocked
		};
	}
	// IPv4-mapped ::ffff:a.b.c.d, whichever way it was written.
	if zero_up_to(10) && w[5] == 0xffff {
		return v4_at(12);
	}
	// Deprecated IPv4-compatible ::a.b.c.d and SIIT ::ffff:0:a.b.c.d. Nothing
	// legitimate uses them and some stacks route them to IPv4.
	if zero_up_to(12) || (zero_up_to(8) && w[4] == 0xffff && w[5] == 0) {
		return IpClass::Blocked;
	}
	if w[0] == 0x64 && w[1] == 0xff9b {
		// NAT64 well-known prefix 64:ff9b::/96 reaches the embedded IPv4;
		// the local-use 64:ff9b:1::/48 embedding is operator-defined.
		return if w[2..6].iter().all(|x| *x == 0) {
			v4_at(12)
		} else {
			IpClass::Blocked
		};
	}
	// 6to4 2002:AABB:CCDD::/48 tunnels to the embedded IPv4.
	if w[0] == 0x2002 {
		return match v4_at(2) {
			IpClass::Public => IpClass::Public,
			_ => IpClass::Blocked,
		};
	}
	// 2001::/23 is IETF protocol assignments: Teredo (2001::/32, which embeds
	// an obfuscated IPv4), benchmarking, ORCHID... none are endpoints.
	if w[0] == 0x2001 && w[1] < 0x200 {
		return IpClass::Blocked;
	}
	// Documentation: 2001:db8::/32 and 3fff::/20.
	if (w[0] == 0x2001 && w[1] == 0x0db8) || (w[0] == 0x3fff && w[1] < 0x1000) {
		return IpClass::Blocked;
	}
	// fc00::/7 unique-local.
	if b[0] >> 1 == 0x7e {
		return IpClass::Private;
	}
	// Allow-list: only global unicast 2000::/3 is public. This also covers
	// fe80::/10 link-local, fec0::/10 site-local, ff00::/8 multicast,
	// 100::/64 discard and any future special-purpose block.
	if b[0] >> 5 != 0b001 {
		return IpClass::Blocked;
	}
	IpClass::Public
}

/// Classifies a parsed address.
pub fn classify_ip_addr(ip: IpAddr) -> IpClass {
	match ip {
		IpAddr::V4(v4) => classify_ipv4(v4),
		IpAddr::V6(v6) => classify_ipv6(v6),
	}
}

/// `classifyIP`: classifies an IP string, canonical dotted-quad IPv4 or any
/// IPv6 spelling, with optional brackets. Numeric IPv4 shorthands such as
/// `2130706433` are `Invalid` here; hostnames go through
/// [`crate::resolve::resolve_public_target`], which normalizes them first.
pub fn classify_ip(ip: &str) -> IpClass {
	let ip = strip_brackets(ip);
	if let Some(v4) = parse_ipv4_strict(ip) {
		return classify_ipv4(v4);
	}
	match parse_ipv6(ip) {
		Some(v6) => classify_ipv6(v6),
		None => IpClass::Invalid,
	}
}

/// True for loopback, RFC 1918 and unique-local addresses, and unparseable input.
pub fn is_private_network_ip(ip: &str) -> bool {
	matches!(classify_ip(ip), IpClass::Private | IpClass::Invalid)
}

/// True for addresses that are never a valid target, and unparseable input.
pub fn is_always_blocked_ip(ip: &str) -> bool {
	matches!(classify_ip(ip), IpClass::Blocked | IpClass::Invalid)
}

/// True for anything that is not a public address.
pub fn is_private_or_blocked_ip(ip: &str) -> bool {
	classify_ip(ip) != IpClass::Public
}

/// Whether `class` may be connected to.
pub(crate) fn is_allowed(class: IpClass, allow_private: bool) -> bool {
	match class {
		IpClass::Public => true,
		IpClass::Private => allow_private,
		IpClass::Blocked | IpClass::Invalid => false,
	}
}

/// Removes one leading `[` and one trailing `]`, independently, like the TS
/// `ip.replace(/^\[|\]$/g, "")`.
pub(crate) fn strip_brackets(host: &str) -> &str {
	let host = host.strip_prefix('[').unwrap_or(host);
	host.strip_suffix(']').unwrap_or(host)
}

/// Canonical dotted-quad only, as Node's `net.isIPv4`: four decimal parts,
/// 0-255, no leading zeros, nothing else.
pub(crate) fn parse_ipv4_strict(ip: &str) -> Option<Ipv4Addr> {
	let mut octets = [0u8; 4];
	let mut parts = ip.split('.');
	for octet in &mut octets {
		let part = parts.next()?;
		let valid = !part.is_empty()
			&& part.len() <= 3
			&& part.bytes().all(|c| c.is_ascii_digit())
			&& (part == "0" || !part.starts_with('0'));
		if !valid {
			return None;
		}
		*octet = part.parse().ok()?;
	}
	parts.next().is_none().then(|| Ipv4Addr::from(octets))
}

/// Any IPv6 spelling, including an embedded dotted IPv4 tail. Zone ids
/// (`fe80::1%eth0`) only make sense for link-local addresses and are refused.
pub(crate) fn parse_ipv6(ip: &str) -> Option<Ipv6Addr> {
	if ip.contains('%') {
		return None;
	}
	ip.parse().ok()
}

/// Largest integer JavaScript represents exactly (`Number.MAX_SAFE_INTEGER`);
/// the TS parser rejects parts above it.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// One part of an `inet_aton` literal: hex (`0x`), octal (leading `0`) or
/// decimal. `None` when it is none of those or above the safe-integer limit.
fn parse_ipv4_part(part: &str) -> Option<u64> {
	let (digits, radix) = if part.len() >= 2 && part[..2].eq_ignore_ascii_case("0x") {
		let digits = &part[2..];
		if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
			return None;
		}
		(digits, 16)
	} else if part.len() > 1 && part.starts_with('0') {
		let digits = &part[1..];
		if !digits.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
			return None;
		}
		(digits, 8)
	} else if !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()) {
		(part, 10)
	} else {
		return None;
	};
	let mut value: u64 = 0;
	for c in digits.chars() {
		let digit = u64::from(c.to_digit(radix)?);
		value = value.checked_mul(u64::from(radix))?.checked_add(digit)?;
		if value > MAX_SAFE_INTEGER {
			return None;
		}
	}
	Some(value)
}

/// `parseIPv4Literal`: parses an IPv4 literal the way `inet_aton` and the
/// WHATWG URL parser do: 1-4 parts, each decimal, octal (`0` prefix) or hex
/// (`0x` prefix), the last part filling the remaining bytes. `2130706433`,
/// `0x7f.1`, `127.1` and `0177.0.0.1` all mean 127.0.0.1, and getaddrinfo
/// would connect to them, so the guard has to understand them too.
pub fn parse_ipv4_literal(input: &str) -> Option<Ipv4Addr> {
	let host = input.strip_suffix('.').unwrap_or(input);
	if host.is_empty() {
		return None;
	}
	let parts: Vec<&str> = host.split('.').collect();
	if parts.len() > 4 {
		return None;
	}
	let mut numbers = Vec::with_capacity(parts.len());
	for part in parts {
		numbers.push(parse_ipv4_part(part)?);
	}
	let last = numbers.pop()?;
	if numbers.iter().any(|n| *n > 255) {
		return None;
	}
	if last >= 1u64 << (8 * (4 - numbers.len())) {
		return None;
	}
	let mut value = last;
	for (i, n) in numbers.iter().enumerate() {
		value += n << (8 * (3 - i));
	}
	Some(Ipv4Addr::from(value as u32))
}

/// Local-development opt-out for the private-network check: lets a dev stack
/// reach loopback and RFC 1918 hosts over plain http on any port.
/// Metadata, link-local and the other always-blocked ranges stay blocked.
///
/// Needs `SSRF_ALLOW_PRIVATE=true` **and** `NODE_ENV` set explicitly to
/// `development` or `test`. Stricter than the TS `isSsrfPrivateAllowedByEnv`,
/// which accepts any `NODE_ENV` other than `production`: a container that
/// forgets `NODE_ENV` must not lose the guard.
pub fn ssrf_private_allowed_by_env() -> bool {
	ssrf_private_allowed(
		std::env::var("SSRF_ALLOW_PRIVATE").ok().as_deref(),
		std::env::var("NODE_ENV").ok().as_deref(),
	)
}

/// [`ssrf_private_allowed_by_env`] on given values.
pub fn ssrf_private_allowed(ssrf_allow_private: Option<&str>, node_env: Option<&str>) -> bool {
	ssrf_allow_private == Some("true") && matches!(node_env, Some("development" | "test"))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The cases from `ssrf.test.ts`, plus a few edge cases checked against
	/// the TS implementation.
	#[test]
	fn ipv4_special_purpose_ranges() {
		use IpClass::*;
		for (ip, expected) in [
			("0.0.0.0", Blocked),
			("0.1.2.3", Blocked),
			("100.64.0.1", Blocked),
			("100.127.255.255", Blocked),
			("100.128.0.1", Public),
			("169.254.169.254", Blocked),
			("192.0.0.170", Blocked),
			("192.0.2.1", Blocked),
			("192.88.99.1", Blocked),
			("198.18.0.1", Blocked),
			("198.19.255.255", Blocked),
			("198.20.0.1", Public),
			("198.51.100.7", Blocked),
			("203.0.113.9", Blocked),
			("224.0.0.1", Blocked),
			("239.255.255.250", Blocked),
			("240.0.0.1", Blocked),
			("255.255.255.255", Blocked),
			("127.255.0.1", Private),
			("10.1.2.3", Private),
			("172.16.0.1", Private),
			("172.31.255.255", Private),
			("172.15.0.1", Public),
			("172.32.0.1", Public),
			("192.168.0.1", Private),
			("8.8.8.8", Public),
			("1.1.1.1", Public),
			("not-an-ip", Invalid),
			("1.2.3", Invalid),
			("1.2.3.04", Invalid),
			("01.2.3.4", Invalid),
			("1.2.3.4 ", Invalid),
			("1.2.3.256", Invalid),
		] {
			assert_eq!(classify_ip(ip), expected, "{ip}");
		}
	}

	#[test]
	fn ipv6_special_purpose_ranges() {
		use IpClass::*;
		for (ip, expected) in [
			("::", Blocked),
			("::1", Private),
			("[::1", Private),
			("::1]", Private),
			("fc00::", Private),
			("fc00::1", Private),
			("fdff:ffff::1", Private),
			("fd00::1", Private),
			("fbff::1", Blocked),
			("fe80::", Blocked),
			("fe80::1", Blocked),
			("febf::1", Blocked),
			("fec0::1", Blocked),
			("ff02::1", Blocked),
			("ff0e::1", Blocked),
			("100::1", Blocked),
			("2001:db8::", Blocked),
			("2001:db8::1", Blocked),
			("3fff::1", Blocked),
			("3fff:1000::1", Public),
			("5f00::1", Blocked),
			("4000::1", Blocked),
			("2000::", Public),
			("fe80::1%eth0", Invalid),
			("1:2:3:4:5:6:7:8:9", Invalid),
			("2606:4700:4700::1111", Public),
			("2a00:1450:4001:80b::200e", Public),
		] {
			assert_eq!(classify_ip(ip), expected, "{ip}");
		}
	}

	#[test]
	fn embedded_ipv4_in_every_spelling() {
		use IpClass::*;
		for (ip, expected) in [
			// IPv4-mapped; WHATWG URL rewrites [::ffff:169.254.169.254] to the hex form.
			("::ffff:a9fe:a9fe", Blocked),
			("::FFFF:A9FE:A9FE", Blocked),
			("::ffff:7f00:1", Private),
			("::FFFF:7F00:1", Private),
			("::ffff:a00:1", Private),
			("0:0:0:0:0:ffff:7f00:0001", Private),
			("[::ffff:7f00:1]", Private),
			("::ffff:808:808", Public),
			("::ffff:1.2.3.4", Public),
			("::ffff:127.0.0.1", Private),
			("::ffff:10.0.0.1", Private),
			("::ffff:169.254.169.254", Blocked),
			("::ffff:0.0.0.0", Blocked),
			// NAT64
			("64:ff9b::", Blocked),
			("64:ff9b::a9fe:a9fe", Blocked),
			("64:ff9b::169.254.169.254", Blocked),
			("64:ff9b::7f00:1", Private),
			("64:ff9b::808:808", Public),
			("64:ff9b:1::a9fe:a9fe", Blocked),
			// 6to4
			("2002::", Blocked),
			("2002:7f00:1::1", Blocked),
			("2002:a9fe:a9fe::", Blocked),
			("2002:a00:1::1", Blocked),
			("2002:808:808::1", Public),
			// Teredo, IPv4-compatible, SIIT
			("2001:0:4136:e378:8000:63bf:3fff:fdd2", Blocked),
			("2001::1", Blocked),
			("::7f00:1", Blocked),
			("::127.0.0.1", Blocked),
			("::8.8.8.8", Blocked),
			("::ffff:0:7f00:1", Blocked),
		] {
			assert_eq!(classify_ip(ip), expected, "{ip}");
		}
	}

	#[test]
	fn private_and_always_blocked_helpers() {
		for ip in [
			"127.0.0.1",
			"10.0.0.5",
			"192.168.1.1",
			"172.16.0.1",
			"::1",
			"fd00::1",
			"::ffff:10.0.0.1",
		] {
			assert!(is_private_network_ip(ip), "{ip}");
			assert!(!is_always_blocked_ip(ip), "{ip}");
		}
		for ip in [
			"169.254.169.254",
			"169.254.0.1",
			"0.0.0.0",
			"100.64.0.1",
			"198.18.0.1",
			"224.0.0.1",
			"255.255.255.255",
			"::",
			"fe80::1",
			"::ffff:169.254.169.254",
		] {
			assert!(is_always_blocked_ip(ip), "{ip}");
			assert!(is_private_or_blocked_ip(ip), "{ip}");
		}
		assert!(!is_private_or_blocked_ip("8.8.8.8"));
	}

	#[test]
	fn ipv4_literals_like_inet_aton() {
		for (input, expected) in [
			("2130706433", Some("127.0.0.1")),
			("0x7f.1", Some("127.0.0.1")),
			("0X7F.1", Some("127.0.0.1")),
			("0x7f000001", Some("127.0.0.1")),
			("0177.0.0.1", Some("127.0.0.1")),
			("127.1", Some("127.0.0.1")),
			("0", Some("0.0.0.0")),
			("000", Some("0.0.0.0")),
			("0x", Some("0.0.0.0")),
			("0x.0x.0x.0x", Some("0.0.0.0")),
			("0xa9fea9fe", Some("169.254.169.254")),
			("169.254.43518", Some("169.254.169.254")),
			("127.0.0.1.", Some("127.0.0.1")),
			("1.0x100", Some("1.0.1.0")),
			("4294967295", Some("255.255.255.255")),
			("1.16777215", Some("1.255.255.255")),
			("1.2.3.", Some("1.2.0.3")),
			("134744072", Some("8.8.8.8")),
			("1.16777216", None),
			("00x1", None),
			("99999999999999999999", None),
			("0xffffffffffffffffff", None),
			("1.2.3..", None),
			(".1.2.3", None),
			("08", None),
			("0.0.0.08", None),
			("example.com", None),
			("1.2.3.4.5", None),
			("256.1.1.1", None),
			("4294967296", None),
			("", None),
			("1..2", None),
			("+1", None),
			("١٢٣", None),
		] {
			assert_eq!(
				parse_ipv4_literal(input)
					.map(|ip| ip.to_string())
					.as_deref(),
				expected,
				"{input}"
			);
		}
	}

	#[test]
	fn private_opt_out_needs_explicit_development() {
		assert!(!ssrf_private_allowed(None, None));
		assert!(!ssrf_private_allowed(None, Some("development")));
		assert!(!ssrf_private_allowed(Some("1"), Some("development")));
		assert!(ssrf_private_allowed(Some("true"), Some("development")));
		assert!(ssrf_private_allowed(Some("true"), Some("test")));
		// Unlike TS, an unset or unknown NODE_ENV keeps the guard on.
		assert!(!ssrf_private_allowed(Some("true"), None));
		assert!(!ssrf_private_allowed(Some("true"), Some("staging")));
		assert!(!ssrf_private_allowed(Some("true"), Some("production")));
	}
}
