//! The DNS the analyzers ask: TXT (SPF, DKIM, DMARC), PTR and A/AAAA
//! (forward-confirmed reverse DNS).
//!
//! The TS used the system resolver and echoed what it found (records, PTR
//! names) into a report anyone can read. Here every question goes to the
//! public resolvers (`state.dns`): the names come from anonymous mail, and
//! inside the cluster the system resolver answers for internal zones. A/AAAA
//! answers in private ranges are dropped by the resolver.

use std::{
	future::Future,
	net::{IpAddr, Ipv4Addr, Ipv6Addr},
	time::Duration,
};

use reloop_dns::{DnsFailure, DnsResolver, Lookup};

/// `withDeadline(…, 2000)` around each TS lookup.
pub const LOOKUP_DEADLINE: Duration = Duration::from_secs(2);

pub trait AnalyzerDns: Sync {
	/// TXT records as character-strings (`resolveTxt`'s `string[][]`).
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send;
	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send;
	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send;
	fn aaaa(&self, name: &str) -> impl Future<Output = Lookup<Ipv6Addr>> + Send;
}

/// The public resolvers with the TS's 2 s deadline per lookup.
#[derive(Clone)]
pub struct PublicDns(DnsResolver);

impl PublicDns {
	pub fn new(resolver: &DnsResolver) -> Self {
		Self(resolver.with_deadline(LOOKUP_DEADLINE))
	}
}

impl AnalyzerDns for PublicDns {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		self.0.txt_chunks(name)
	}

	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send {
		self.0.ptr(ip)
	}

	fn a(&self, name: &str) -> impl Future<Output = Lookup<Ipv4Addr>> + Send {
		self.0.a(name)
	}

	fn aaaa(&self, name: &str) -> impl Future<Output = Lookup<Ipv6Addr>> + Send {
		self.0.aaaa(name)
	}
}

/// The `err.code || "DNS lookup failed"` a failed TS lookup reported, or
/// `None` when DNS answered.
pub fn error_code<T>(lookup: &Lookup<T>) -> Option<&'static str> {
	match lookup {
		Lookup::Answer(_) => None,
		Lookup::NxDomain => Some("ENOTFOUND"),
		Lookup::NoData => Some("ENODATA"),
		// The TS deadline rejected with a plain Error (no code).
		Lookup::Failed(DnsFailure::Timeout) => Some("DNS lookup failed"),
		Lookup::Failed(failure) => Some(failure.node_code()),
	}
}

/// Each TXT record's strings joined (`r.join("")`).
pub fn joined<T: AsRef<[String]>>(records: &[T]) -> Vec<String> {
	records.iter().map(|r| r.as_ref().concat()).collect()
}

#[cfg(test)]
pub mod fixture {
	//! The DNS answers in `testdata/dns.json`, shared with `capture.ts`.

	use std::collections::HashMap;

	use serde::Deserialize;
	use serde_json::Value;

	use super::*;

	#[derive(Deserialize)]
	pub struct Fixtures {
		pub txt: HashMap<String, Value>,
		pub ptr: HashMap<String, Value>,
		pub a: HashMap<String, Value>,
		pub aaaa: HashMap<String, Value>,
	}

	pub struct FixtureDns(pub Fixtures);

	fn failure<T>(code: &str) -> Lookup<T> {
		match code {
			"ENOTFOUND" => Lookup::NxDomain,
			"ENODATA" => Lookup::NoData,
			"DEADLINE" => Lookup::Failed(DnsFailure::Timeout),
			"ESERVFAIL" => Lookup::Failed(DnsFailure::ServFail),
			_ => Lookup::Failed(DnsFailure::Other),
		}
	}

	fn lookup<T>(
		table: &HashMap<String, Value>,
		key: &str,
		map: impl Fn(&Value) -> Option<T>,
	) -> Lookup<T> {
		match table.get(key) {
			None => Lookup::NxDomain,
			Some(Value::String(code)) => failure(code),
			Some(Value::Array(items)) => {
				let records: Vec<T> = items.iter().filter_map(map).collect();
				if records.is_empty() {
					Lookup::NoData
				} else {
					Lookup::Answer(records)
				}
			}
			Some(_) => Lookup::Failed(DnsFailure::Other),
		}
	}

	impl AnalyzerDns for FixtureDns {
		async fn txt(&self, name: &str) -> Lookup<Vec<String>> {
			lookup(&self.0.txt, name, |v| {
				v.as_array().map(|chunks| {
					chunks
						.iter()
						.filter_map(|c| c.as_str().map(str::to_string))
						.collect()
				})
			})
		}

		async fn ptr(&self, ip: IpAddr) -> Lookup<String> {
			lookup(&self.0.ptr, &ip.to_string(), |v| {
				v.as_str().map(str::to_string)
			})
		}

		async fn a(&self, name: &str) -> Lookup<Ipv4Addr> {
			lookup(&self.0.a, name, |v| v.as_str().and_then(|s| s.parse().ok()))
		}

		async fn aaaa(&self, name: &str) -> Lookup<Ipv6Addr> {
			lookup(&self.0.aaaa, name, |v| {
				v.as_str().and_then(|s| s.parse().ok())
			})
		}
	}
}
