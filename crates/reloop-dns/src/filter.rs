//! Which addresses and names a public tool may report or connect to, a port
//! of `apps/backend/tools/src/lib/ssrf.ts` on top of the platform guard in
//! [`reloop_webhook_delivery::ssrf`].
//!
//! The platform guard judges NAT64 (`64:ff9b::/96`) and 6to4 (`2002::/16`)
//! addresses by the IPv4 address they embed. The tools are stricter, as in
//! TypeScript: those prefixes tunnel to arbitrary IPv4, so any answer inside
//! them is dropped, public embedding or not.

use std::net::{IpAddr, Ipv6Addr};

use reloop_webhook_delivery::ssrf::{IpClass, classify_ip, classify_ip_addr};

/// Tunnelling prefixes the tools never report: NAT64 (well-known and
/// local-use) and 6to4.
fn is_tunnel_prefix(ip: Ipv6Addr) -> bool {
	let w = ip.segments();
	(w[0] == 0x64 && w[1] == 0xff9b) || w[0] == 0x2002
}

/// True for anything that is not a plain public address: private, loopback,
/// link-local, metadata, multicast, documentation, reserved, NAT64/6to4.
pub fn is_private_or_blocked_ip(ip: IpAddr) -> bool {
	if classify_ip_addr(ip) != IpClass::Public {
		return true;
	}
	match ip {
		IpAddr::V4(_) => false,
		IpAddr::V6(v6) => is_tunnel_prefix(v6),
	}
}

/// [`is_private_or_blocked_ip`] for text. Canonical dotted-quad IPv4 or any
/// IPv6 spelling (brackets allowed); anything else, including numeric IPv4
/// shorthands such as `2130706433`, is treated as blocked.
pub fn is_private_or_blocked_ip_str(ip: &str) -> bool {
	if classify_ip(ip) != IpClass::Public {
		return true;
	}
	let bare = ip.trim_start_matches('[').trim_end_matches(']');
	match bare.parse::<IpAddr>() {
		Ok(addr) => is_private_or_blocked_ip(addr),
		Err(_) => true,
	}
}

/// May this address be shown to an anonymous caller or connected to?
pub fn is_public_ip(ip: IpAddr) -> bool {
	!is_private_or_blocked_ip(ip)
}

const BLOCKED_HOSTS: &[&str] = &[
	"localhost",
	"localhost.localdomain",
	"metadata.google.internal",
	"metadata",
];

/// Names that only resolve inside a private network (Docker, k8s, mDNS,
/// home LANs).
const PRIVATE_SUFFIXES: &[&str] = &[
	".localhost",
	".internal",
	".local",
	".localdomain",
	".home.arpa",
	".lan",
	".intranet",
	".corp",
	".private",
];

/// `isBlockedHostname`: internal-looking names (`localhost`, `redis`,
/// `*.svc.cluster.local`, `*.internal`) and non-public IP literals. A single
/// label is a container or search-domain name, so it is blocked too.
pub fn is_blocked_hostname(hostname: &str) -> bool {
	let host = hostname.trim().to_ascii_lowercase();
	let host = host.strip_prefix('[').unwrap_or(&host);
	let host = host.strip_suffix(']').unwrap_or(host);
	let host = host.strip_suffix('.').unwrap_or(host);
	if host.is_empty() {
		return true;
	}
	if let Ok(ip) = host.parse::<IpAddr>() {
		return is_private_or_blocked_ip(ip);
	}
	if BLOCKED_HOSTS.contains(&host) || PRIVATE_SUFFIXES.iter().any(|s| host.ends_with(s)) {
		return true;
	}
	!host.contains('.')
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Golden cases from `apps/backend/tools/test/ssrf.test.ts`.
	#[test]
	fn blocks_what_the_ts_tools_block() {
		for ip in [
			"64:ff9b::a00:5",
			"64:ff9b:1::1",
			"2002:7f00:1::1",
			"2001:0:4136:e378::1",
			"::7f00:1",
			"::127.0.0.1",
			"::ffff:7f00:1",
			"::ffff:10.0.0.5",
			"ff02::1",
			"fec0::1",
			"fe80::1",
			"fd00::1",
			"100::1",
			"::",
			"::1",
			"192.0.0.8",
			"192.88.99.1",
			"127.0.0.1",
			"169.254.169.254",
			"10.1.2.3",
			"172.20.0.4",
			"192.168.1.1",
			"100.64.0.1",
			"0.0.0.0",
			"240.0.0.1",
			"not-an-ip",
			"2130706433",
			// Stricter than the platform guard: public IPv4 behind a tunnel prefix.
			"64:ff9b::808:808",
			"2002:808:808::1",
		] {
			assert!(is_private_or_blocked_ip_str(ip), "{ip}");
		}
		for ip in [
			"1.1.1.1",
			"93.184.216.34",
			"2606:4700:4700::1111",
			"[2606:4700:4700::1111]",
		] {
			assert!(!is_private_or_blocked_ip_str(ip), "{ip}");
		}
	}

	#[test]
	fn blocked_hostnames() {
		for host in [
			"localhost",
			"redis",
			"postgres.",
			"kubernetes.default.svc.cluster.local",
			"metadata.google.internal",
			"printer.home.arpa",
			"[::1]",
			"127.0.0.1",
			"",
			" . ",
			"LOCALHOST",
		] {
			assert!(is_blocked_hostname(host), "{host:?}");
		}
		assert!(!is_blocked_hostname("reloop.sh"));
		assert!(!is_blocked_hostname("1.1.1.1"));
	}
}
