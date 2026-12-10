//! The client IP address, for rate limits, the failed-authentication
//! throttle and audit logs. Port of `@reloop/auth/middleware/client-ip.ts`;
//! both must return the same string for the same request, because the
//! result is part of shared Redis keys (`rl:api:ip:<ip>`).
//!
//! # Rule
//!
//! 1. With `TRUST_CLOUDFLARE_HEADERS=true`, a valid `cf-connecting-ip` wins.
//!    Only set this when the origin accepts traffic from Cloudflare alone
//!    (firewall or authenticated origin pulls): otherwise anyone can send the
//!    header and pick their own IP.
//! 2. Otherwise `x-forwarded-for`, counted from the right: our edge proxy
//!    appends (Traefik) or overwrites (Caddy, `header_up X-Forwarded-For
//!    {remote}`) the address it saw, so the right-most entry is the one we can
//!    trust and anything to its left was written by the client.
//!    `TRUSTED_PROXY_HOPS` (default 1) is the number of proxies in front of
//!    the service; the client is the entry that many places from the right
//!    (the left-most one when the header is shorter). `0` ignores the header.
//! 3. When that entry is missing or not an IP address, the socket peer.
//!
//! `x-real-ip` is never read: no proxy in front of Reloop sets it, so it
//! would only ever carry what the client wrote.
//!
//! Addresses are normalized so both runtimes agree: an optional port is
//! dropped, IPv4-mapped IPv6 (`::ffff:1.2.3.4`) becomes IPv4, and IPv6 is
//! printed in RFC 5952 form.

use std::{
	net::{IpAddr, SocketAddr},
	sync::OnceLock,
};

use axum::{extract::ConnectInfo, http::HeaderMap, http::request::Parts};

use crate::config::{env_opt, env_parse};

/// How far proxy headers are trusted. See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIpPolicy {
	/// Proxies in front of the service that append to `x-forwarded-for`.
	pub trusted_proxy_hops: usize,
	/// Honour `cf-connecting-ip` (only safe behind Cloudflare alone).
	pub trust_cloudflare: bool,
}

impl Default for ClientIpPolicy {
	fn default() -> Self {
		Self {
			trusted_proxy_hops: 1,
			trust_cloudflare: false,
		}
	}
}

impl ClientIpPolicy {
	/// `TRUSTED_PROXY_HOPS` (1) and `TRUST_CLOUDFLARE_HEADERS` (`false`; only
	/// the exact value `true`, ignoring case, enables it).
	pub fn from_env() -> Self {
		Self {
			trusted_proxy_hops: env_parse::<usize>("TRUSTED_PROXY_HOPS", 1),
			trust_cloudflare: env_opt("TRUST_CLOUDFLARE_HEADERS")
				.is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
		}
	}

	/// The policy from the environment, read once per process.
	pub fn global() -> &'static Self {
		static POLICY: OnceLock<ClientIpPolicy> = OnceLock::new();
		POLICY.get_or_init(Self::from_env)
	}

	/// The client IP for a request, or `None` when neither the trusted
	/// headers nor the socket give one.
	pub fn resolve(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> Option<IpAddr> {
		if self.trust_cloudflare
			&& let Some(ip) = headers
				.get("cf-connecting-ip")
				.and_then(|v| v.to_str().ok())
				.and_then(parse_ip)
		{
			return Some(ip);
		}
		self.forwarded(headers)
			.or_else(|| peer.map(|ip| ip.to_canonical()))
	}

	fn forwarded(&self, headers: &HeaderMap) -> Option<IpAddr> {
		if self.trusted_proxy_hops == 0 {
			return None;
		}
		// Repeated header lines are one comma-separated list (RFC 9110 5.3).
		let mut chain = Vec::new();
		for value in headers.get_all("x-forwarded-for") {
			chain.extend(value.to_str().ok()?.split(','));
		}
		if chain.is_empty() {
			return None;
		}
		let index = chain.len().saturating_sub(self.trusted_proxy_hops);
		parse_ip(chain[index])
	}
}

/// An IP address from a header value: trimmed, port dropped, IPv4-mapped
/// IPv6 unwrapped. `None` when it is not an address.
pub fn parse_ip(value: &str) -> Option<IpAddr> {
	let value = value.trim();
	// Zone ids (`fe80::1%eth0`) are local to a host; Node rejects them too.
	if value.contains('%') {
		return None;
	}
	let ip = value
		.parse::<IpAddr>()
		.or_else(|_| value.parse::<SocketAddr>().map(|addr| addr.ip()))
		.ok()
		.or_else(|| {
			value
				.strip_prefix('[')
				.and_then(|v| v.strip_suffix(']'))
				.and_then(|v| v.parse::<IpAddr>().ok())
		})?;
	Some(ip.to_canonical())
}

/// The client IP under [`ClientIpPolicy::global`].
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>) -> Option<IpAddr> {
	ClientIpPolicy::global().resolve(headers, peer)
}

/// The socket peer, which [`crate::server::serve`] records for every
/// connection.
pub fn peer_ip(parts: &Parts) -> Option<IpAddr> {
	parts
		.extensions
		.get::<ConnectInfo<SocketAddr>>()
		.map(|info| info.0.ip())
}

/// [`client_ip`] for an extractor or handler holding the request parts, e.g.
/// to fill an audit log's `ip_address`.
pub fn client_ip_from_parts(parts: &Parts) -> Option<IpAddr> {
	client_ip(&parts.headers, peer_ip(parts))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
		let mut map = HeaderMap::new();
		for (name, value) in pairs {
			map.append(*name, value.parse().unwrap());
		}
		map
	}

	const PEER: Option<IpAddr> = Some(IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 9)));

	fn resolve(policy: ClientIpPolicy, pairs: &[(&'static str, &str)]) -> Option<String> {
		policy
			.resolve(&headers(pairs), PEER)
			.map(|ip| ip.to_string())
	}

	#[test]
	fn takes_the_entry_our_proxy_added() {
		let policy = ClientIpPolicy::default();
		// The client wrote 6.6.6.6; the proxy appended the real address.
		assert_eq!(
			resolve(policy, &[("x-forwarded-for", "6.6.6.6, 203.0.113.7")]).as_deref(),
			Some("203.0.113.7")
		);
		assert_eq!(
			resolve(policy, &[("x-forwarded-for", "203.0.113.7")]).as_deref(),
			Some("203.0.113.7")
		);
		// Repeated header lines count as one list; the last line is the proxy's.
		assert_eq!(
			resolve(
				policy,
				&[
					("x-forwarded-for", "6.6.6.6"),
					("x-forwarded-for", "203.0.113.7")
				]
			)
			.as_deref(),
			Some("203.0.113.7")
		);
	}

	#[test]
	fn counts_hops_from_the_right() {
		let two = ClientIpPolicy {
			trusted_proxy_hops: 2,
			..Default::default()
		};
		assert_eq!(
			resolve(
				two,
				&[("x-forwarded-for", "6.6.6.6, 203.0.113.7, 10.0.0.2")]
			)
			.as_deref(),
			Some("203.0.113.7")
		);
		assert_eq!(
			resolve(two, &[("x-forwarded-for", "203.0.113.7")]).as_deref(),
			Some("203.0.113.7")
		);
		let none = ClientIpPolicy {
			trusted_proxy_hops: 0,
			..Default::default()
		};
		assert_eq!(
			resolve(none, &[("x-forwarded-for", "203.0.113.7")]).as_deref(),
			Some("10.0.0.9")
		);
	}

	#[test]
	fn ignores_client_controlled_headers_by_default() {
		let policy = ClientIpPolicy::default();
		assert_eq!(
			resolve(
				policy,
				&[
					("cf-connecting-ip", "6.6.6.6"),
					("x-real-ip", "7.7.7.7"),
					("true-client-ip", "8.8.8.8")
				]
			)
			.as_deref(),
			Some("10.0.0.9")
		);
		assert_eq!(policy.resolve(&HeaderMap::new(), None), None);
	}

	#[test]
	fn trusts_cloudflare_only_when_enabled() {
		let cloudflare = ClientIpPolicy {
			trust_cloudflare: true,
			..Default::default()
		};
		let sent = [
			("cf-connecting-ip", "198.51.100.4"),
			("x-forwarded-for", "203.0.113.7"),
		];
		assert_eq!(resolve(cloudflare, &sent).as_deref(), Some("198.51.100.4"));
		assert_eq!(
			resolve(ClientIpPolicy::default(), &sent).as_deref(),
			Some("203.0.113.7")
		);
		assert_eq!(
			resolve(
				cloudflare,
				&[
					("cf-connecting-ip", "nope"),
					("x-forwarded-for", "203.0.113.7")
				]
			)
			.as_deref(),
			Some("203.0.113.7")
		);
	}

	#[test]
	fn falls_back_to_the_peer_on_garbage() {
		let policy = ClientIpPolicy::default();
		for bad in ["", "unknown", "1.2.3.4, ", "fe80::1%eth0", "01.2.3.4"] {
			assert_eq!(
				resolve(policy, &[("x-forwarded-for", bad)]).as_deref(),
				Some("10.0.0.9"),
				"{bad:?}"
			);
		}
	}

	/// The same vectors are in `packages/auth/test/client-ip.test.ts`.
	#[test]
	fn normalizes_like_the_ts_side() {
		for (raw, expected) in [
			(" 203.0.113.7 ", "203.0.113.7"),
			("203.0.113.7:8080", "203.0.113.7"),
			("::ffff:203.0.113.7", "203.0.113.7"),
			("[2001:DB8:0:0:0:0:0:1]:443", "2001:db8::1"),
			("[2001:db8::1]", "2001:db8::1"),
			(
				"2001:0db8:0000:0000:0001:0000:0000:0001",
				"2001:db8::1:0:0:1",
			),
			("2001:db8:0:1:1:1:1:1", "2001:db8:0:1:1:1:1:1"),
			("::1", "::1"),
		] {
			assert_eq!(
				parse_ip(raw).map(|ip| ip.to_string()).as_deref(),
				Some(expected),
				"{raw:?}"
			);
		}
	}
}
