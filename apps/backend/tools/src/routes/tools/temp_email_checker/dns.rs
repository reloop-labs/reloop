//! The DNS side of the address checks: MX (`mx-lookup.ts`), the disposable
//! DNSBL (`dnsbl-lookup.ts`) and MX infrastructure fingerprinting. Behind
//! [`CheckDns`] so the controllers are tested on fixtures, without network.

use std::{
	collections::{HashMap, VecDeque},
	future::Future,
	net::Ipv4Addr,
	sync::{LazyLock, Mutex},
	time::{Duration, Instant},
};

use reloop_dns::{DnsFailure, DnsResolver, Lookup, MxRecord};

use super::js::locale_compare;

const MX_TIMEOUT: Duration = Duration::from_millis(1500);
const IMPLICIT_MX_TIMEOUT: Duration = Duration::from_millis(1000);
const MX_IP_TIMEOUT: Duration = Duration::from_millis(800);
const DNSBL_TIMEOUT: Duration = Duration::from_millis(1000);
const MX_RECORD_CAP: usize = 20;

const DNSBL_ZONE: &str = "multi.surbl.org";
const DNSBL_CACHE_TTL: Duration = Duration::from_secs(3600);
const DNSBL_CACHE_SIZE: usize = 10_000;
const DNSBL_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// `MxLookupResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MxLookup {
	Ok(Vec<String>),
	Empty,
	Error,
}

/// `DnsblLookupResult` (only `listed` is used by the controller).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DnsblLookup {
	pub listed: bool,
	pub records: Vec<String>,
}

/// The DNS questions an address check asks. Implementations must not panic.
pub trait CheckDns: Send + Sync {
	/// MX hosts of `domain`, lowest priority first (`lookupMxRecords`).
	fn mx(&self, domain: &str) -> impl Future<Output = MxLookup> + Send;
	/// Disposable / web-spam listing on SURBL (`lookupDnsbl`).
	fn dnsbl(&self, domain: &str) -> impl Future<Output = DnsblLookup> + Send;
	/// Whether the MX hosts belong to known disposable infrastructure
	/// (`inspectMxInfrastructure`).
	fn disposable_mx(&self, mx_hosts: &[String]) -> impl Future<Output = bool> + Send;
	/// Whether `domain` has an A record to fall back on (`checkImplicitMx`).
	fn implicit_mx(&self, domain: &str) -> impl Future<Output = bool> + Send;
}

/// [`CheckDns`] over the service's resolvers.
#[derive(Clone)]
pub struct LiveDns {
	/// Public resolvers (MX, A).
	pub dns: DnsResolver,
	/// `DNSBL_RESOLVERS` / system resolver, for `<domain>.multi.surbl.org`
	/// only (SURBL refuses the public resolvers).
	pub dnsbl: DnsResolver,
}

impl CheckDns for LiveDns {
	async fn mx(&self, domain: &str) -> MxLookup {
		mx_outcome(self.dns.with_deadline(MX_TIMEOUT).mx(domain).await)
	}

	async fn dnsbl(&self, domain: &str) -> DnsblLookup {
		let clean = domain.trim().to_lowercase();
		let clean = clean.strip_suffix('.').unwrap_or(&clean).to_string();
		if clean.is_empty() {
			return DnsblLookup::default();
		}
		if let Some(hit) = DNSBL_CACHE.get(&clean) {
			return hit;
		}
		let query = format!("{clean}.{DNSBL_ZONE}");
		let lookup = self
			.dnsbl
			.with_deadline(DNSBL_TIMEOUT)
			.a_unfiltered(&query)
			.await;
		match dnsbl_outcome(lookup) {
			Some(result) => {
				DNSBL_CACHE.set(clean, result.clone());
				result
			}
			// Network error, timeout or a refused query: fail open, uncached.
			None => DnsblLookup::default(),
		}
	}

	async fn disposable_mx(&self, mx_hosts: &[String]) -> bool {
		let resolver = self.dns.with_deadline(MX_IP_TIMEOUT);
		// Fail open on DNS error or timeout (no addresses).
		inspect_mx_infrastructure(
			mx_hosts,
			|host| async move { resolver.a(&host).await.records() },
		)
		.await
	}

	async fn implicit_mx(&self, domain: &str) -> bool {
		!self
			.dns
			.with_deadline(IMPLICIT_MX_TIMEOUT)
			.a(domain)
			.await
			.as_slice()
			.is_empty()
	}
}

/// NODATA, NXDOMAIN and NOTIMP mean "no MX" (`EMPTY_MX_CODES`); any other
/// failure is "unknown".
pub fn mx_outcome(lookup: Lookup<MxRecord>) -> MxLookup {
	match lookup {
		Lookup::Answer(records) => {
			let hosts = normalize_mx_records(records);
			if hosts.is_empty() {
				MxLookup::Empty
			} else {
				MxLookup::Ok(hosts)
			}
		}
		Lookup::NoData | Lookup::NxDomain | Lookup::Failed(DnsFailure::NotImp) => MxLookup::Empty,
		Lookup::Failed(_) => MxLookup::Error,
	}
}

/// `normalizeMxRecords`: by priority, then `localeCompare` on the exchange;
/// root dot stripped, lowercased, de-duplicated, at most 20.
pub fn normalize_mx_records(mut records: Vec<MxRecord>) -> Vec<String> {
	records.sort_by(|a, b| {
		a.priority
			.cmp(&b.priority)
			.then_with(|| locale_compare(&a.exchange, &b.exchange))
	});
	let mut hosts: Vec<String> = Vec::new();
	for record in records {
		let host = record
			.exchange
			.strip_suffix('.')
			.unwrap_or(&record.exchange);
		let host = host.to_lowercase();
		if host.is_empty() || hosts.contains(&host) {
			continue;
		}
		hosts.push(host);
		if hosts.len() >= MX_RECORD_CAP {
			break;
		}
	}
	hosts
}

/// SURBL return codes: any `127.0.0.x` with `x > 1` is a listing.
/// `127.0.0.1` means SURBL refused the query (blocked resolver), so it is a
/// failure, not a listing (TS counted it as listed). `None` = failed, don't
/// cache.
pub fn dnsbl_outcome(lookup: Lookup<Ipv4Addr>) -> Option<DnsblLookup> {
	match lookup {
		Lookup::Answer(ips) => {
			if ips.iter().any(|ip| ip.octets() == [127, 0, 0, 1]) {
				tracing::warn!("SURBL refused the query (127.0.0.1); check DNSBL_RESOLVERS");
				return None;
			}
			let listed = ips.iter().any(|ip| {
				let [a, b, c, d] = ip.octets();
				[a, b, c] == [127, 0, 0] && d > 0
			});
			Some(DnsblLookup {
				listed,
				records: ips.iter().map(Ipv4Addr::to_string).collect(),
			})
		}
		Lookup::NoData | Lookup::NxDomain => Some(DnsblLookup::default()),
		Lookup::Failed(_) => None,
	}
}

/// What the MX host names alone say (steps 1 and 2 of
/// `inspectMxInfrastructure`): `None` for no hosts or a known provider.
pub struct MxHostVerdict {
	pub is_disposable: bool,
	/// The primary host whose A records step 3 checks.
	pub resolve: Option<String>,
}

pub fn classify_mx_hosts(mx_hosts: &[String]) -> Option<MxHostVerdict> {
	if mx_hosts.is_empty() || detect_smtp_provider(mx_hosts).is_some() {
		return None;
	}
	if mx_hosts
		.iter()
		.any(|host| email_validation::is_disposable_mx_host(host))
	{
		return Some(MxHostVerdict {
			is_disposable: true,
			resolve: None,
		});
	}
	Some(MxHostVerdict {
		is_disposable: false,
		resolve: mx_hosts.first().cloned(),
	})
}

/// `inspectMxInfrastructure`: a known provider passes; a known disposable
/// MX host, or a primary MX resolving (through `resolve_a`) to a known
/// disposable server IP, fails.
pub async fn inspect_mx_infrastructure<F, Fut>(mx_hosts: &[String], resolve_a: F) -> bool
where
	F: FnOnce(String) -> Fut,
	Fut: Future<Output = Vec<Ipv4Addr>>,
{
	let Some(verdict) = classify_mx_hosts(mx_hosts) else {
		return false;
	};
	if verdict.is_disposable {
		return true;
	}
	let Some(primary) = verdict.resolve else {
		return false;
	};
	resolve_a(primary)
		.await
		.iter()
		.any(|ip| email_validation::is_disposable_mx_ip(&ip.to_string()))
}

/// `detectSmtpProvider`.
pub fn detect_smtp_provider(mx_records: &[String]) -> Option<&'static str> {
	if mx_records.is_empty() {
		return None;
	}
	let joined = mx_records.join(" ").to_lowercase();
	let has = |needles: &[&str]| needles.iter().any(|needle| joined.contains(needle));
	if has(&["google", "googlemail", "aspmx"]) {
		Some("Google Workspace")
	} else if has(&["outlook", "microsoft", "office365"]) {
		Some("Microsoft 365")
	} else if has(&["protonmail", "proton.me"]) {
		Some("Proton Mail")
	} else if has(&["zoho"]) {
		Some("Zoho Mail")
	} else if has(&["icloud", "apple"]) {
		Some("Apple iCloud")
	} else if has(&["yahoo", "yahoodns"]) {
		Some("Yahoo Mail")
	} else if has(&["fastmail"]) {
		Some("Fastmail")
	} else if has(&["inbound.reloop.sh"]) {
		Some("Reloop")
	} else {
		None
	}
}

/// The in-process SURBL cache: 10,000 domains for an hour. When full,
/// expired entries go first, then the oldest insert (as the TS `Map`).
struct DnsblCache {
	inner: Mutex<CacheInner>,
}

#[derive(Default)]
struct CacheInner {
	entries: HashMap<String, (DnsblLookup, Instant)>,
	/// Sweeping a full cache for expired entries is O(n): at most once a
	/// minute, so a flood of new domains can't make every insert pay it.
	last_sweep: Option<Instant>,
	/// Insertion order; may hold keys already removed (skipped on eviction).
	order: VecDeque<String>,
}

static DNSBL_CACHE: LazyLock<DnsblCache> = LazyLock::new(|| DnsblCache {
	inner: Mutex::new(CacheInner::default()),
});

impl DnsblCache {
	fn get(&self, domain: &str) -> Option<DnsblLookup> {
		let mut inner = self.inner.lock().ok()?;
		let (result, expires_at) = inner.entries.get(domain)?;
		if Instant::now() > *expires_at {
			inner.entries.remove(domain);
			return None;
		}
		Some(result.clone())
	}

	fn set(&self, domain: String, result: DnsblLookup) {
		let Ok(mut inner) = self.inner.lock() else {
			return;
		};
		let now = Instant::now();
		if inner.entries.len() >= DNSBL_CACHE_SIZE && !inner.entries.contains_key(&domain) {
			if inner
				.last_sweep
				.is_none_or(|at| now.duration_since(at) >= DNSBL_SWEEP_INTERVAL)
			{
				inner.last_sweep = Some(now);
				inner
					.entries
					.retain(|_, (_, expires_at)| now <= *expires_at);
			}
			while inner.entries.len() >= DNSBL_CACHE_SIZE {
				let Some(oldest) = inner.order.pop_front() else {
					break;
				};
				inner.entries.remove(&oldest);
			}
		}
		if inner.order.len() > DNSBL_CACHE_SIZE * 2 {
			let CacheInner { entries, order, .. } = &mut *inner;
			order.retain(|key| entries.contains_key(key));
		}
		if !inner.entries.contains_key(&domain) {
			inner.order.push_back(domain.clone());
		}
		inner
			.entries
			.insert(domain, (result, now + DNSBL_CACHE_TTL));
	}

	#[cfg(test)]
	fn len(&self) -> usize {
		self.inner.lock().unwrap().entries.len()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn mx(exchange: &str, priority: u16) -> MxRecord {
		MxRecord {
			exchange: exchange.into(),
			priority,
		}
	}

	/// `normalizeMxRecords` vector from `test/temp-email-checker.test.ts`.
	#[test]
	fn normalizes_like_ts() {
		assert_eq!(
			normalize_mx_records(vec![
				mx("mx2.temp-mail.org.", 20),
				mx("MX1.temp-mail.org", 10),
				mx("mx1.temp-mail.org.", 10),
				mx("backup.temp-mail.org", 30),
			]),
			[
				"mx1.temp-mail.org",
				"mx2.temp-mail.org",
				"backup.temp-mail.org"
			]
		);
		let many: Vec<MxRecord> = (0..30).map(|i| mx(&format!("mx{i}.x.com"), 10)).collect();
		assert_eq!(normalize_mx_records(many).len(), 20);
		// Null MX (RFC 7505): exchange "" is dropped, so the domain has none.
		assert_eq!(mx_outcome(Lookup::Answer(vec![mx("", 0)])), MxLookup::Empty);
	}

	/// `isEmptyMxError`: NODATA / NXDOMAIN / NOTIMP are "no MX", the rest unknown.
	#[test]
	fn empty_versus_failed() {
		assert_eq!(mx_outcome(Lookup::NoData), MxLookup::Empty);
		assert_eq!(mx_outcome(Lookup::NxDomain), MxLookup::Empty);
		assert_eq!(
			mx_outcome(Lookup::Failed(DnsFailure::NotImp)),
			MxLookup::Empty
		);
		assert_eq!(
			mx_outcome(Lookup::Failed(DnsFailure::Timeout)),
			MxLookup::Error
		);
		assert_eq!(
			mx_outcome(Lookup::Failed(DnsFailure::ServFail)),
			MxLookup::Error
		);
	}

	#[test]
	fn surbl_codes() {
		let listed = dnsbl_outcome(Lookup::Answer(vec![Ipv4Addr::new(127, 0, 0, 4)])).unwrap();
		assert!(listed.listed);
		assert_eq!(listed.records, ["127.0.0.4"]);
		assert!(
			!dnsbl_outcome(Lookup::Answer(vec![Ipv4Addr::new(127, 0, 1, 4)]))
				.unwrap()
				.listed
		);
		assert_eq!(
			dnsbl_outcome(Lookup::Answer(vec![Ipv4Addr::LOCALHOST])),
			None
		);
		assert_eq!(
			dnsbl_outcome(Lookup::NxDomain),
			Some(DnsblLookup::default())
		);
		assert_eq!(dnsbl_outcome(Lookup::Failed(DnsFailure::Timeout)), None);
	}

	#[test]
	fn providers_and_infrastructure() {
		assert_eq!(
			detect_smtp_provider(&["aspmx.l.google.com".into()]),
			Some("Google Workspace")
		);
		assert_eq!(
			detect_smtp_provider(&["inbound.reloop.sh".into()]),
			Some("Reloop")
		);
		assert_eq!(detect_smtp_provider(&["mail.acme.com".into()]), None);
		assert!(classify_mx_hosts(&["aspmx.l.google.com".into()]).is_none());
		assert!(
			classify_mx_hosts(&["mx1.1secmail.com".into()])
				.unwrap()
				.is_disposable
		);
		let unknown = classify_mx_hosts(&["mail.acme.com".into(), "b.acme.com".into()]).unwrap();
		assert!(!unknown.is_disposable);
		assert_eq!(unknown.resolve.as_deref(), Some("mail.acme.com"));
	}

	#[test]
	fn cache_is_bounded_and_expires() {
		let cache = DnsblCache {
			inner: Mutex::new(CacheInner::default()),
		};
		for i in 0..DNSBL_CACHE_SIZE + 50 {
			cache.set(format!("d{i}.com"), DnsblLookup::default());
		}
		assert_eq!(cache.len(), DNSBL_CACHE_SIZE);
		assert!(cache.get("d0.com").is_none());
		assert!(
			cache
				.get(&format!("d{}.com", DNSBL_CACHE_SIZE + 49))
				.is_some()
		);
		cache.inner.lock().unwrap().entries.insert(
			"old.com".into(),
			(
				DnsblLookup::default(),
				Instant::now() - Duration::from_secs(1),
			),
		);
		assert!(cache.get("old.com").is_none());
	}
}
