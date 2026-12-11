//! A hickory resolver pinned to explicit name servers, with typed outcomes.
//!
//! What every lookup gets:
//! - **Explicit servers only.** [`DnsResolver::public`] asks Cloudflare and
//!   Google; it never reads `/etc/resolv.conf` or `/etc/hosts`, which inside
//!   Docker/k8s answer for internal names (`redis`, `*.svc.cluster.local`).
//!   [`DnsResolver::system`] exists only for DNSBL zones (see its docs).
//! - **Fully qualified names.** Every query name gets a trailing dot, so no
//!   search domain (`ndots:5` in k8s) is ever appended.
//! - **Private answers dropped.** `A`/`AAAA` answers that are not plain
//!   public addresses ([`crate::filter`]) are removed before the caller sees
//!   them; if nothing is left the outcome is [`Lookup::NoData`]. Only
//!   [`DnsResolver::a_unfiltered`] (DNSBL return codes are `127.0.0.x`)
//!   skips this.
//! - **Deadlines.** Each server attempt has `timeout`; the whole lookup,
//!   retries included, has `deadline`.
//! - **Bounded concurrency.** At most `max_in_flight` lookups per resolver
//!   are outstanding; extra callers wait for a slot (inside the deadline).
//! - **Typed outcome.** NXDOMAIN and NODATA are answers ("nothing here");
//!   timeouts, SERVFAIL, REFUSED... are [`Lookup::Failed`], so a tool can say
//!   "unknown" instead of "missing" (`lib/dns-txt.ts`'s `failed` flag).
//! - **Cache.** hickory's response cache, TTLs capped at 5 minutes positive
//!   and 1 minute negative.

use std::{
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
	sync::Arc,
	time::Duration,
};

use hickory_resolver::{
	Resolver, TokioResolver,
	config::{NameServerConfig, ResolveHosts, ResolverConfig, ResolverOpts},
	net::{DnsError, NetError, runtime::TokioRuntimeProvider},
	proto::{
		op::ResponseCode,
		rr::{Name, RData, RecordType},
	},
};
use tokio::sync::Semaphore;

use crate::{
	filter::{is_blocked_hostname, is_public_ip},
	name::PUBLIC_RESOLVERS,
};

/// The outcome of one lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup<T> {
	/// At least one record of the requested type (after filtering).
	Answer(Vec<T>),
	/// The name exists but has no such record (Node `ENODATA`), or every
	/// address answer was private and dropped.
	NoData,
	/// The name does not exist (Node `ENOTFOUND`).
	NxDomain,
	/// No usable answer: we don't know.
	Failed(DnsFailure),
}

/// Why a lookup produced no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsFailure {
	/// No server answered within the timeout / deadline.
	Timeout,
	/// SERVFAIL (DNSBLs answer this to shared public resolvers).
	ServFail,
	Refused,
	/// NOTIMP. `mx-lookup.ts` treats it as "no MX"; decide per tool.
	NotImp,
	/// Not a valid DNS name (too long, empty label...).
	InvalidName,
	/// Anything else: network errors, other response codes, truncation.
	Other,
}

impl DnsFailure {
	/// Node's `err.code` for the same situation. Some TS tools echo it
	/// (`check-spf.ts`, `check-dkim.ts`); keep it for parity.
	pub fn node_code(self) -> &'static str {
		match self {
			Self::Timeout => "ETIMEOUT",
			Self::ServFail => "ESERVFAIL",
			Self::Refused => "EREFUSED",
			Self::NotImp => "ENOTIMP",
			Self::InvalidName => "EBADNAME",
			Self::Other => "ECONNREFUSED",
		}
	}
}

impl<T> Lookup<T> {
	/// The records, empty unless [`Lookup::Answer`].
	pub fn records(self) -> Vec<T> {
		match self {
			Self::Answer(records) => records,
			_ => Vec::new(),
		}
	}

	pub fn as_slice(&self) -> &[T] {
		match self {
			Self::Answer(records) => records,
			_ => &[],
		}
	}

	/// True when DNS did not give an answer we can trust (TS `failed`).
	pub fn failed(&self) -> bool {
		matches!(self, Self::Failed(_))
	}

	/// True for NXDOMAIN and NODATA: DNS answered "nothing here".
	pub fn is_empty_answer(&self) -> bool {
		matches!(self, Self::NoData | Self::NxDomain)
	}

	pub fn map<U>(self, f: impl FnOnce(Vec<T>) -> Vec<U>) -> Lookup<U> {
		match self {
			Self::Answer(records) => Lookup::from_records(f(records)),
			Self::NoData => Lookup::NoData,
			Self::NxDomain => Lookup::NxDomain,
			Self::Failed(failure) => Lookup::Failed(failure),
		}
	}

	/// `Answer` when non-empty, else `NoData`.
	fn from_records(records: Vec<T>) -> Self {
		if records.is_empty() {
			Self::NoData
		} else {
			Self::Answer(records)
		}
	}
}

/// An MX answer, shaped like Node's `{exchange, priority}`: the exchange is
/// lowercase-insensitive as served, without the trailing dot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MxRecord {
	pub exchange: String,
	pub priority: u16,
}

/// An SOA answer (Node `resolveSoa` fields).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoaRecord {
	pub nsname: String,
	pub hostmaster: String,
	pub serial: u32,
	pub refresh: i32,
	pub retry: i32,
	pub expire: i32,
	pub minttl: u32,
}

/// Tuning for a [`DnsResolver`]. Defaults match the TS public resolver
/// (`timeout: 2000, tries: 2`).
#[derive(Debug, Clone)]
pub struct ResolverSettings {
	/// Per attempt against one server.
	pub timeout: Duration,
	pub attempts: usize,
	/// For the whole lookup, including waiting for a concurrency slot.
	pub deadline: Duration,
	pub max_in_flight: usize,
	pub cache_size: u64,
	/// 0x20 case randomization (spoofing defence). Cloudflare and Google
	/// preserve case; leave it off for arbitrary (DNSBL, system) servers.
	pub case_randomization: bool,
}

impl Default for ResolverSettings {
	fn default() -> Self {
		Self {
			timeout: Duration::from_secs(2),
			attempts: 2,
			deadline: Duration::from_secs(5),
			max_in_flight: 256,
			cache_size: 4096,
			case_randomization: false,
		}
	}
}

/// Cheap to clone: clones share the cache, connections and the in-flight
/// limit.
#[derive(Clone)]
pub struct DnsResolver {
	inner: TokioResolver,
	deadline: Duration,
	slots: Arc<Semaphore>,
}

fn options(settings: &ResolverSettings) -> ResolverOpts {
	let mut opts = ResolverOpts::default();
	opts.timeout = settings.timeout;
	opts.attempts = settings.attempts;
	opts.cache_size = settings.cache_size;
	opts.use_hosts_file = ResolveHosts::Never;
	opts.ndots = 0;
	opts.positive_max_ttl = Some(Duration::from_secs(300));
	opts.negative_max_ttl = Some(Duration::from_secs(60));
	opts.case_randomization = settings.case_randomization;
	opts.try_tcp_on_error = true;
	opts
}

impl DnsResolver {
	/// The public resolvers (1.1.1.1, 1.0.0.1, 8.8.8.8, 8.8.4.4). Use this for
	/// every question about the public internet.
	pub fn public() -> Self {
		let servers: Vec<IpAddr> = PUBLIC_RESOLVERS
			.iter()
			.filter_map(|s| s.parse().ok())
			.collect();
		Self::with_servers(
			&servers,
			ResolverSettings {
				case_randomization: true,
				..ResolverSettings::default()
			},
		)
	}

	/// A resolver that asks exactly `servers` (UDP, TCP fallback). An empty
	/// list falls back to the public resolvers.
	pub fn with_servers(servers: &[IpAddr], settings: ResolverSettings) -> Self {
		let servers: Vec<IpAddr> = if servers.is_empty() {
			PUBLIC_RESOLVERS
				.iter()
				.filter_map(|s| s.parse().ok())
				.collect()
		} else {
			servers.to_vec()
		};
		let config = ResolverConfig::from_name_servers(
			servers
				.into_iter()
				.map(NameServerConfig::udp_and_tcp)
				.collect(),
		);
		Self::build(config, &settings)
	}

	/// The host's configured resolver (`/etc/resolv.conf`), for **DNSBL zone
	/// queries only** when `DNSBL_RESOLVERS` is unset: Spamhaus and SURBL
	/// refuse shared public resolvers. Never use it for a name the caller
	/// chose: inside Docker/k8s it answers for internal names. DNSBL names
	/// are always `<subject>.<fixed zone>.` and FQDN, so search domains and
	/// internal zones can't apply. The hosts file is still ignored. Falls
	/// back to the public resolvers when the system config can't be read.
	pub fn system(settings: ResolverSettings) -> Self {
		match hickory_resolver::system_conf::read_system_conf() {
			Ok((config, _)) => {
				let (_, _, servers) = config.into_parts();
				Self::build(ResolverConfig::from_name_servers(servers), &settings)
			}
			Err(error) => {
				tracing::warn!(error = %error, "Could not read the system DNS config; using public resolvers");
				Self::with_servers(&[], settings)
			}
		}
	}

	/// `DNSBL_RESOLVERS` if set (comma-separated IPs), else [`Self::system`].
	pub fn dnsbl(servers_env: Option<&str>) -> Self {
		let servers: Vec<IpAddr> = servers_env
			.unwrap_or_default()
			.split(',')
			.filter_map(|s| s.trim().parse().ok())
			.collect();
		let settings = ResolverSettings {
			timeout: Duration::from_millis(2500),
			attempts: 1,
			deadline: Duration::from_secs(3),
			..ResolverSettings::default()
		};
		if servers.is_empty() {
			Self::system(settings)
		} else {
			Self::with_servers(&servers, settings)
		}
	}

	fn build(config: ResolverConfig, settings: &ResolverSettings) -> Self {
		// No search domains: queries are FQDN anyway, and this makes sure.
		let (_, _, servers) = config.into_parts();
		let config = ResolverConfig::from_name_servers(servers);
		let inner = Resolver::builder_with_config(config, TokioRuntimeProvider::default())
			.with_options(options(settings))
			.build()
			.expect("a resolver with explicit name servers always builds");
		Self {
			inner,
			deadline: settings.deadline,
			slots: Arc::new(Semaphore::new(settings.max_in_flight.max(1))),
		}
	}

	/// A clone with another overall deadline (e.g. 1.2 s per DKIM selector).
	pub fn with_deadline(&self, deadline: Duration) -> Self {
		Self {
			deadline,
			..self.clone()
		}
	}

	/// Generic lookup returning the raw record data of `record_type` (CAA,
	/// SRV, ...). `A`/`AAAA` data is filtered like [`Self::a`].
	pub async fn records(&self, name: &str, record_type: RecordType) -> Lookup<RData> {
		self.query(name, record_type, true).await
	}

	async fn query(&self, name: &str, record_type: RecordType, filter: bool) -> Lookup<RData> {
		let Some(fqdn) = fqdn(name) else {
			return Lookup::Failed(DnsFailure::InvalidName);
		};
		let run = async {
			let _slot = self.slots.acquire().await.ok();
			self.inner.lookup(fqdn, record_type).await
		};
		let result = match tokio::time::timeout(self.deadline, run).await {
			Ok(result) => result,
			Err(_) => return Lookup::Failed(DnsFailure::Timeout),
		};
		match result {
			Ok(lookup) => Lookup::from_records(
				lookup
					.answers()
					.iter()
					.filter(|record| record.record_type() == record_type)
					.map(|record| record.data.clone())
					.filter(|data| !filter || keep_address(data))
					.collect(),
			),
			Err(error) => classify_error(&error),
		}
	}

	/// TXT records, each record's strings joined and trimmed; empty ones
	/// dropped (`flattenTxt`).
	pub async fn txt(&self, name: &str) -> Lookup<String> {
		self.txt_chunks(name).await.map(|records| {
			records
				.into_iter()
				.map(|chunks| chunks.concat().trim().to_string())
				.filter(|record| !record.is_empty())
				.collect()
		})
	}

	/// TXT records as their character-strings (Node `resolveTxt`'s
	/// `string[][]`), lossily decoded as UTF-8.
	pub async fn txt_chunks(&self, name: &str) -> Lookup<Vec<String>> {
		self.records(name, RecordType::TXT).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::TXT(txt) => Some(
						txt.txt_data
							.iter()
							.map(|chunk| String::from_utf8_lossy(chunk).into_owned())
							.collect(),
					),
					_ => None,
				})
				.collect()
		})
	}

	pub async fn mx(&self, name: &str) -> Lookup<MxRecord> {
		self.records(name, RecordType::MX).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::MX(mx) => Some(MxRecord {
						exchange: name_text(&mx.exchange),
						priority: mx.preference,
					}),
					_ => None,
				})
				.collect()
		})
	}

	/// Public IPv4 addresses of `name`. Blocked hostnames (`localhost`,
	/// `redis`, `*.internal`, ...) are not queried and give `NoData`, like
	/// `resolvePublicIpv4`'s empty list.
	pub async fn a(&self, name: &str) -> Lookup<Ipv4Addr> {
		if is_blocked_hostname(name) {
			return Lookup::NoData;
		}
		self.records(name, RecordType::A).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::A(a) => Some(a.0),
					_ => None,
				})
				.collect()
		})
	}

	/// Public IPv6 addresses of `name` (see [`Self::a`]).
	pub async fn aaaa(&self, name: &str) -> Lookup<Ipv6Addr> {
		if is_blocked_hostname(name) {
			return Lookup::NoData;
		}
		self.records(name, RecordType::AAAA).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::AAAA(aaaa) => Some(aaaa.0),
					_ => None,
				})
				.collect()
		})
	}

	/// A records **without** the private-address filter. Only for DNSBL
	/// queries, whose answers are return codes such as `127.0.0.2`. Never
	/// show the result as an address or connect to it.
	pub async fn a_unfiltered(&self, name: &str) -> Lookup<Ipv4Addr> {
		self.query(name, RecordType::A, false).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::A(a) => Some(a.0),
					_ => None,
				})
				.collect()
		})
	}

	pub async fn ns(&self, name: &str) -> Lookup<String> {
		self.names(name, RecordType::NS).await
	}

	pub async fn cname(&self, name: &str) -> Lookup<String> {
		self.names(name, RecordType::CNAME).await
	}

	/// PTR names for `ip` (Node `reverse`).
	pub async fn ptr(&self, ip: IpAddr) -> Lookup<String> {
		self.names(&crate::name::reverse_name(ip), RecordType::PTR)
			.await
	}

	async fn names(&self, name: &str, record_type: RecordType) -> Lookup<String> {
		self.records(name, record_type).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::NS(ns) => Some(name_text(&ns.0)),
					RData::CNAME(cname) => Some(name_text(&cname.0)),
					RData::PTR(ptr) => Some(name_text(&ptr.0)),
					_ => None,
				})
				.collect()
		})
	}

	pub async fn soa(&self, name: &str) -> Lookup<SoaRecord> {
		self.records(name, RecordType::SOA).await.map(|data| {
			data.into_iter()
				.filter_map(|rdata| match rdata {
					RData::SOA(soa) => Some(SoaRecord {
						nsname: name_text(&soa.mname),
						hostmaster: name_text(&soa.rname),
						serial: soa.serial,
						refresh: soa.refresh,
						retry: soa.retry,
						expire: soa.expire,
						minttl: soa.minimum,
					}),
					_ => None,
				})
				.collect()
		})
	}

	/// `domainExists`: `Some(true)` when the name answers SOA or NODATA,
	/// `Some(false)` on NXDOMAIN, `None` when DNS failed.
	pub async fn domain_exists(&self, domain: &str) -> Option<bool> {
		match self.soa(domain).await {
			Lookup::Answer(_) | Lookup::NoData => Some(true),
			Lookup::NxDomain => Some(false),
			Lookup::Failed(_) => None,
		}
	}
}

/// Keep non-address data; keep addresses only when public.
fn keep_address(data: &RData) -> bool {
	match data {
		RData::A(a) => is_public_ip(IpAddr::V4(a.0)),
		RData::AAAA(aaaa) => is_public_ip(IpAddr::V6(aaaa.0)),
		_ => true,
	}
}

/// `name` as an absolute DNS name (trailing dot added), or `None` when it is
/// not a valid name. Input is expected to be ASCII already (callers
/// normalize with [`crate::name::normalize_domain`]).
pub fn fqdn(name: &str) -> Option<Name> {
	let trimmed = name.trim();
	if trimmed.is_empty() || trimmed.len() > 254 || !trimmed.is_ascii() {
		return None;
	}
	let mut parsed = Name::from_ascii(trimmed).ok()?;
	parsed.set_fqdn(true);
	Some(parsed)
}

/// A name as Node prints it: ASCII, no trailing dot.
fn name_text(name: &Name) -> String {
	let text = name.to_ascii();
	text.strip_suffix('.').unwrap_or(&text).to_string()
}

fn classify_error<T>(error: &NetError) -> Lookup<T> {
	if error.is_nx_domain() {
		return Lookup::NxDomain;
	}
	if error.is_no_records_found() {
		return Lookup::NoData;
	}
	Lookup::Failed(match error {
		NetError::Timeout => DnsFailure::Timeout,
		NetError::Dns(DnsError::ResponseCode(ResponseCode::ServFail)) => DnsFailure::ServFail,
		NetError::Dns(DnsError::ResponseCode(ResponseCode::Refused)) => DnsFailure::Refused,
		NetError::Dns(DnsError::ResponseCode(ResponseCode::NotImp)) => DnsFailure::NotImp,
		_ => DnsFailure::Other,
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn fqdn_appends_the_root() {
		assert_eq!(fqdn("example.com").unwrap().to_ascii(), "example.com.");
		assert_eq!(fqdn("example.com.").unwrap().to_ascii(), "example.com.");
		assert!(fqdn("").is_none());
		assert!(fqdn("münchen.de").is_none());
		assert!(fqdn(&"a.".repeat(200)).is_none());
		assert!(fqdn(&format!("{}.com", "a".repeat(64))).is_none());
	}

	#[test]
	fn address_answers_are_filtered() {
		use hickory_resolver::proto::rr::rdata::{A, AAAA, CNAME};
		assert!(!keep_address(&RData::A(A(Ipv4Addr::new(10, 0, 0, 1)))));
		assert!(!keep_address(&RData::A(A(Ipv4Addr::new(127, 0, 0, 1)))));
		assert!(!keep_address(&RData::AAAA(AAAA(
			"64:ff9b::808:808".parse().unwrap()
		))));
		assert!(keep_address(&RData::A(A(Ipv4Addr::new(1, 1, 1, 1)))));
		assert!(keep_address(&RData::CNAME(CNAME(Name::root()))));
	}

	#[test]
	fn lookup_helpers() {
		let answer: Lookup<u8> = Lookup::Answer(vec![1]);
		assert_eq!(answer.as_slice(), [1]);
		assert!(!answer.failed());
		assert_eq!(answer.map(|_| Vec::<u8>::new()), Lookup::NoData);
		assert!(Lookup::<u8>::NxDomain.is_empty_answer());
		assert!(Lookup::<u8>::Failed(DnsFailure::Timeout).failed());
		assert_eq!(DnsFailure::ServFail.node_code(), "ESERVFAIL");
	}

	/// No resolver listening on a TEST-NET address: the deadline fires and the
	/// outcome is a failure, not "no record".
	#[tokio::test]
	async fn unreachable_servers_fail_not_empty() {
		let resolver = DnsResolver::with_servers(
			&["192.0.2.53".parse().unwrap()],
			ResolverSettings {
				timeout: Duration::from_millis(100),
				attempts: 1,
				deadline: Duration::from_millis(300),
				..ResolverSettings::default()
			},
		);
		let outcome = resolver.txt("example.com").await;
		assert!(outcome.failed(), "{outcome:?}");
		assert_eq!(resolver.domain_exists("example.com").await, None);
	}

	#[tokio::test]
	async fn blocked_names_never_reach_dns() {
		let resolver = DnsResolver::with_servers(
			&["192.0.2.53".parse().unwrap()],
			ResolverSettings {
				deadline: Duration::from_millis(50),
				..ResolverSettings::default()
			},
		);
		for name in ["localhost", "redis", "kubernetes.default.svc.cluster.local"] {
			assert_eq!(resolver.a(name).await, Lookup::NoData, "{name}");
			assert_eq!(resolver.aaaa(name).await, Lookup::NoData, "{name}");
		}
		assert_eq!(
			resolver.txt("bad..name").await,
			Lookup::Failed(DnsFailure::InvalidName)
		);
	}

	/// Live checks against the public resolvers. Skipped (not failed) when
	/// the machine has no outbound DNS, e.g. in a sandboxed CI job.
	#[tokio::test]
	async fn live_public_lookups() {
		let resolver = DnsResolver::public();
		let probe = resolver.txt("google.com").await;
		if probe.failed() {
			eprintln!("skipping: no outbound DNS ({probe:?})");
			return;
		}
		assert!(probe.as_slice().iter().any(|r| r.starts_with("v=spf1")));
		assert!(!resolver.mx("gmail.com").await.as_slice().is_empty());
		assert_eq!(
			resolver
				.txt("this-name-does-not-exist-reloop-test.invalid")
				.await,
			Lookup::NxDomain
		);
		assert_eq!(
			resolver.domain_exists("reloop-nx-test-zz9.com").await,
			Some(false)
		);
		assert_eq!(resolver.domain_exists("google.com").await, Some(true));
		// localtest.me resolves to 127.0.0.1 publicly: the answer is dropped.
		assert_eq!(resolver.a("localtest.me").await, Lookup::NoData);
		assert!(!resolver.ns("google.com").await.as_slice().is_empty());
	}
}
