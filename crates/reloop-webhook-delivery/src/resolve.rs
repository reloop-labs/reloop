//! Turning a hostname into addresses that may be connected to
//! (`resolvePublicTarget`), and the reqwest DNS resolver that applies it at
//! connect time so the checked addresses are the ones used.

use std::{
	net::{IpAddr, SocketAddr},
	time::Duration,
};

use crate::ssrf::{
	IpClass, classify_ip, classify_ip_addr, is_allowed, parse_ipv4_literal, strip_brackets,
};

/// DNS gets this long; getaddrinfo itself has no deadline.
const DNS_TIMEOUT: Duration = Duration::from_secs(5);

/// The target was refused, or its name did not resolve. Its message says
/// which address was refused; that is the caller's own URL, so it is safe
/// to show them.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct SsrfBlocked(pub String);

impl SsrfBlocked {
	fn address(ip: impl std::fmt::Display) -> Self {
		Self(format!(
			"Outbound request to private/local IP address {ip} is blocked"
		))
	}
}

/// Where a request may go: every address the name resolved to passed the
/// check, and `pinned_ip` is the one to connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget {
	pub hostname: String,
	pub pinned_ip: IpAddr,
	pub all_ips: Vec<IpAddr>,
}

impl ResolvedTarget {
	/// 4 or 6, like the TS `family`.
	pub fn family(&self) -> u8 {
		if self.pinned_ip.is_ipv4() { 4 } else { 6 }
	}
}

/// `resolvePublicTarget`: resolves `hostname` and checks that every address
/// is a permitted target (private ones only with `allow_private`).
///
/// IP literals never touch DNS, and numeric IPv4 shorthands (`2130706433`,
/// `0x7f.1`) are normalized first, since getaddrinfo would accept them.
/// Every DNS answer must pass, not just the one used: a resolver that mixes
/// a public and a private record is otherwise a coin flip away from SSRF.
///
/// The caller must connect to these addresses and not resolve the name
/// again, or a DNS-rebinding server can answer differently the second time.
/// [`crate::http::PinnedClient`] does this for HTTP.
pub async fn resolve_public_target(
	hostname: &str,
	allow_private: bool,
) -> Result<ResolvedTarget, SsrfBlocked> {
	let hostname = strip_brackets(hostname);
	if hostname.is_empty() {
		return Err(SsrfBlocked("Outbound request has no host".into()));
	}

	if let Some(ip) = literal_ip(hostname)? {
		return if is_allowed(classify_ip_addr(ip), allow_private) {
			Ok(ResolvedTarget {
				hostname: hostname.to_string(),
				pinned_ip: ip,
				all_ips: vec![ip],
			})
		} else {
			Err(SsrfBlocked::address(ip))
		};
	}

	let lookup = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((hostname, 0)))
		.await
		.map_err(|_| SsrfBlocked(format!("DNS lookup timed out for {hostname}")))?
		.map_err(|e| SsrfBlocked(format!("DNS lookup failed for {hostname}: {e}")))?;
	let mut ips: Vec<IpAddr> = Vec::new();
	for addr in lookup {
		if !ips.contains(&addr.ip()) {
			ips.push(addr.ip());
		}
	}
	check_answers(hostname, ips, allow_private)
}

/// The DNS half of [`resolve_public_target`], on the answers.
fn check_answers(
	hostname: &str,
	ips: Vec<IpAddr>,
	allow_private: bool,
) -> Result<ResolvedTarget, SsrfBlocked> {
	let Some(first) = ips.first().copied() else {
		return Err(SsrfBlocked(format!(
			"DNS lookup returned no addresses for {hostname}"
		)));
	};
	if let Some(bad) = ips
		.iter()
		.find(|ip| !is_allowed(classify_ip_addr(**ip), allow_private))
	{
		return Err(SsrfBlocked::address(bad));
	}
	// Local stacks resolve `localhost` to both ::1 and 127.0.0.1; prefer the
	// IPv4 one, which dev servers listen on more often.
	let pinned = if allow_private {
		ips.iter().copied().find(IpAddr::is_ipv4).unwrap_or(first)
	} else {
		first
	};
	Ok(ResolvedTarget {
		hostname: hostname.to_string(),
		pinned_ip: pinned,
		all_ips: ips,
	})
}

/// The address `hostname` names literally, if it is one. A string with a
/// `:` that is not a valid IPv6 address (zone ids included) is refused
/// rather than sent to DNS.
fn literal_ip(hostname: &str) -> Result<Option<IpAddr>, SsrfBlocked> {
	if let Some(v4) = parse_ipv4_literal(hostname) {
		return Ok(Some(IpAddr::V4(v4)));
	}
	if !hostname.contains(':') {
		return Ok(None);
	}
	match classify_ip(hostname) {
		IpClass::Invalid => Err(SsrfBlocked::address(hostname)),
		_ => Ok(crate::ssrf::parse_ipv6(hostname).map(IpAddr::V6)),
	}
}

/// reqwest DNS resolver that only returns addresses [`resolve_public_target`]
/// accepted, pinned one first. Because reqwest connects to exactly what the
/// resolver returns, the check and the connection cannot disagree (no DNS
/// rebinding window), and TLS SNI and `Host` keep the original hostname.
pub(crate) struct GuardedResolver {
	pub allow_private: bool,
}

impl reqwest::dns::Resolve for GuardedResolver {
	fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
		let allow_private = self.allow_private;
		let host = name.as_str().to_string();
		Box::pin(async move {
			let target = resolve_public_target(&host, allow_private).await?;
			let mut addrs = vec![SocketAddr::new(target.pinned_ip, 0)];
			addrs.extend(
				target
					.all_ips
					.iter()
					.filter(|ip| **ip != target.pinned_ip)
					.map(|ip| SocketAddr::new(*ip, 0)),
			);
			let addrs: reqwest::dns::Addrs = Box::new(addrs.into_iter());
			Ok(addrs)
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ip(s: &str) -> IpAddr {
		s.parse().unwrap()
	}

	#[tokio::test]
	async fn private_literals_need_allow_private() {
		assert!(resolve_public_target("127.0.0.1", false).await.is_err());
		let target = resolve_public_target("127.0.0.1", true).await.unwrap();
		assert_eq!(target.pinned_ip, ip("127.0.0.1"));
		for allowed in ["10.0.0.8", "192.168.0.2", "::1"] {
			assert_eq!(
				resolve_public_target(allowed, true)
					.await
					.unwrap()
					.pinned_ip,
				ip(allowed)
			);
		}
		let bracketed = resolve_public_target("[::1]", true).await.unwrap();
		assert_eq!(bracketed.pinned_ip, ip("::1"));
		assert_eq!(bracketed.family(), 6);
	}

	#[tokio::test]
	async fn allow_private_still_blocks_metadata_and_reserved() {
		for blocked in [
			"169.254.169.254",
			"0.0.0.0",
			"100.64.1.1",
			"198.19.0.1",
			"224.0.0.1",
			"::",
			"fe80::1",
		] {
			let error = resolve_public_target(blocked, true).await.unwrap_err();
			assert!(error.0.contains("is blocked"), "{blocked}: {error}");
		}
	}

	/// The bypasses from `ssrf.test.ts`. None reaches DNS: they are literals
	/// (the error names the normalized address, not a lookup failure).
	#[tokio::test]
	async fn literal_bypasses_are_rejected_without_dns() {
		for host in [
			"2130706433",
			"0x7f.1",
			"0177.0.0.1",
			"127.1",
			"0",
			"0xa9fea9fe",
			"::ffff:a9fe:a9fe",
			"[::ffff:7f00:1]",
			"64:ff9b::a9fe:a9fe",
			"2002:a9fe:a9fe::1",
			"::7f00:1",
			"fe80::1%25eth0",
			"fe80::1%eth0",
		] {
			let error = resolve_public_target(host, false).await.unwrap_err();
			assert!(
				error
					.0
					.starts_with("Outbound request to private/local IP address"),
				"{host}: {error}"
			);
		}
		assert_eq!(
			resolve_public_target("", false).await.unwrap_err().0,
			"Outbound request has no host"
		);
	}

	#[tokio::test]
	async fn numeric_shorthand_pins_the_normalized_address() {
		let target = resolve_public_target("134744072", false).await.unwrap();
		assert_eq!(target.pinned_ip, ip("8.8.8.8"));
		assert_eq!(target.family(), 4);
		assert_eq!(
			resolve_public_target("1.1.1.1", true)
				.await
				.unwrap()
				.pinned_ip,
			ip("1.1.1.1")
		);
	}

	#[test]
	fn every_dns_answer_must_pass() {
		// A rebinding resolver mixing a public and a private record.
		let mixed = vec![ip("93.184.216.34"), ip("169.254.169.254")];
		assert!(check_answers("rebind.example", mixed, false).is_err());
		for mapped in ["::ffff:7f00:1", "64:ff9b::a9fe:a9fe"] {
			assert!(check_answers("rebind.example", vec![ip(mapped)], false).is_err());
		}
		assert!(check_answers("empty.example", vec![], true).is_err());
		let dual = vec![ip("::1"), ip("127.0.0.1")];
		let target = check_answers("localhost", dual.clone(), true).unwrap();
		assert_eq!(target.pinned_ip, ip("127.0.0.1"));
		assert!(check_answers("localhost", dual, false).is_err());
	}

	#[tokio::test]
	async fn localhost_resolves_only_with_allow_private() {
		assert!(resolve_public_target("localhost", false).await.is_err());
		let target = resolve_public_target("localhost", true).await.unwrap();
		assert!(target.pinned_ip.is_loopback());
	}
}
