//! The DNS the SPF / DKIM / DMARC evaluation needs, behind a small trait so
//! tests run on fixtures instead of the network.

use std::{future::Future, time::Duration};

use reloop_dns::{DnsResolver, Lookup, MxRecord};

/// TXT and MX lookups with a per-lookup deadline. Production uses
/// [`DnsResolver`] (`state.dns`: public resolvers only, FQDN names, typed
/// outcomes); tests use a fixture.
pub trait AuthDns: Sync {
	/// TXT records as their character-strings (Node `resolveTxt`).
	fn txt(
		&self,
		name: &str,
		deadline: Duration,
	) -> impl Future<Output = Lookup<Vec<String>>> + Send;

	/// MX records in answer order (Node `resolveMx`).
	fn mx(&self, name: &str, deadline: Duration) -> impl Future<Output = Lookup<MxRecord>> + Send;
}

impl AuthDns for DnsResolver {
	fn txt(
		&self,
		name: &str,
		deadline: Duration,
	) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		let resolver = self.with_deadline(deadline);
		let name = name.to_string();
		async move { resolver.txt_chunks(&name).await }
	}

	fn mx(&self, name: &str, deadline: Duration) -> impl Future<Output = Lookup<MxRecord>> + Send {
		let resolver = self.with_deadline(deadline);
		let name = name.to_string();
		async move { resolver.mx(&name).await }
	}
}

impl<T: AuthDns> AuthDns for &T {
	fn txt(
		&self,
		name: &str,
		deadline: Duration,
	) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		(**self).txt(name, deadline)
	}

	fn mx(&self, name: &str, deadline: Duration) -> impl Future<Output = Lookup<MxRecord>> + Send {
		(**self).mx(name, deadline)
	}
}

/// DNS fixtures shared by the auth-checker, spoof-checker, who-sends and
/// dns-lookup tests (and the golden files under `testdata/`, which the TS
/// service produced from the same fixtures).
#[cfg(test)]
pub mod fixture {
	use std::{
		collections::HashMap,
		sync::{
			Mutex,
			atomic::{AtomicUsize, Ordering},
		},
	};

	use reloop_dns::DnsFailure;
	use serde::Deserialize;
	use serde_json::Value;

	use super::*;

	/// One fixture answer: records, or a Node error code (`ENODATA`,
	/// `ENOTFOUND`, `ETIMEOUT`, `ESERVFAIL`, `EREFUSED`, `ENOTIMP`; `HANG` is a
	/// lookup that never answers, i.e. a timeout).
	#[derive(Debug, Clone, Deserialize)]
	#[serde(untagged)]
	pub enum Answer<T> {
		Code(String),
		Records(Vec<T>),
	}

	/// Node error code → typed outcome.
	pub fn outcome<T: Clone, U>(answer: Option<&Answer<T>>, map: impl Fn(&T) -> U) -> Lookup<U> {
		match answer {
			None => Lookup::NxDomain,
			Some(Answer::Records(records)) if records.is_empty() => Lookup::NoData,
			Some(Answer::Records(records)) => Lookup::Answer(records.iter().map(map).collect()),
			Some(Answer::Code(code)) => match code.as_str() {
				"ENODATA" => Lookup::NoData,
				"ENOTFOUND" => Lookup::NxDomain,
				"ETIMEOUT" | "HANG" => Lookup::Failed(DnsFailure::Timeout),
				"ESERVFAIL" => Lookup::Failed(DnsFailure::ServFail),
				"EREFUSED" => Lookup::Failed(DnsFailure::Refused),
				"ENOTIMP" => Lookup::Failed(DnsFailure::NotImp),
				_ => Lookup::Failed(DnsFailure::Other),
			},
		}
	}

	#[derive(Debug, Clone, Deserialize)]
	pub struct FixtureMx {
		pub exchange: String,
		pub priority: u16,
	}

	/// Record sets keyed by lowercase name. A name missing from a map is
	/// NXDOMAIN.
	#[derive(Debug, Default, Deserialize)]
	#[serde(default)]
	pub struct FixtureDns {
		pub txt: HashMap<String, Answer<Vec<String>>>,
		pub mx: HashMap<String, Answer<FixtureMx>>,
		pub ns: HashMap<String, Answer<String>>,
		pub a: HashMap<String, Answer<String>>,
		pub aaaa: HashMap<String, Answer<String>>,
		pub cname: HashMap<String, Answer<String>>,
		pub soa: HashMap<String, Answer<Value>>,
		pub caa: HashMap<String, Answer<Value>>,
		pub srv: HashMap<String, Answer<Value>>,
		pub ptr: HashMap<String, Answer<String>>,
		/// Every name queried, in order (`<type> <name>`).
		#[serde(skip)]
		pub queries: Mutex<Vec<String>>,
		#[serde(skip)]
		pub count: AtomicUsize,
	}

	impl FixtureDns {
		pub fn from_json(value: Value) -> Self {
			serde_json::from_value(value).expect("valid DNS fixture")
		}

		pub fn record(&self, kind: &str, name: &str) -> String {
			self.count.fetch_add(1, Ordering::SeqCst);
			let key = name.to_ascii_lowercase();
			self.queries.lock().unwrap().push(format!("{kind} {key}"));
			key
		}

		pub fn queried(&self) -> Vec<String> {
			self.queries.lock().unwrap().clone()
		}
	}

	impl AuthDns for FixtureDns {
		fn txt(&self, name: &str, _: Duration) -> impl Future<Output = Lookup<Vec<String>>> + Send {
			let key = self.record("TXT", name);
			let result = outcome(self.txt.get(&key), Clone::clone);
			async move { result }
		}

		fn mx(&self, name: &str, _: Duration) -> impl Future<Output = Lookup<MxRecord>> + Send {
			let key = self.record("MX", name);
			let result = outcome(self.mx.get(&key), |mx| MxRecord {
				exchange: mx.exchange.clone(),
				priority: mx.priority,
			});
			async move { result }
		}
	}

	/// The shared fixture set (`testdata/dns_fixtures.json`).
	pub fn fixtures() -> FixtureDns {
		FixtureDns::from_json(
			serde_json::from_str(include_str!("testdata/dns_fixtures.json")).expect("fixture JSON"),
		)
	}

	/// One TS output (`testdata/goldens.json`, written by the TS service
	/// from the same fixtures; `resolvedAt` / `responseTimeMs` normalized).
	#[derive(Debug, Deserialize)]
	pub struct Golden {
		pub tool: String,
		pub input: Value,
		pub status: u16,
		pub body: Value,
	}

	pub fn goldens(tool: &str) -> Vec<Golden> {
		let all: Vec<Golden> =
			serde_json::from_str(include_str!("testdata/goldens.json")).expect("golden JSON");
		let picked: Vec<Golden> = all.into_iter().filter(|g| g.tool == tool).collect();
		assert!(!picked.is_empty(), "no goldens for {tool}");
		picked
	}

	pub fn input_str<'a>(golden: &'a Golden, field: &str) -> Option<&'a str> {
		golden.input.get(field).and_then(Value::as_str)
	}

	/// Same status and the same JSON, byte for byte (field order included),
	/// after normalizing the clock fields. `prepare` may reorder parts whose
	/// order TS left unspecified.
	pub fn assert_golden<T: serde::Serialize>(
		result: reloop_service::ApiResult<T>,
		golden: &Golden,
		prepare: impl Fn(&mut Value),
	) {
		let (status, mut body) = match result {
			Ok(body) => (200, serde_json::to_value(body).unwrap()),
			Err(error) => {
				let body = &error.body;
				let mut map = serde_json::Map::new();
				map.insert("message".into(), body.message.clone().into());
				if let Some(why) = &body.why {
					map.insert("why".into(), why.clone().into());
				}
				if let Some(fix) = &body.fix {
					map.insert("fix".into(), fix.clone().into());
				}
				map.insert("link".into(), body.link.clone().into());
				(error.status.as_u16(), Value::Object(map))
			}
		};
		if let Some(object) = body.as_object_mut()
			&& object.contains_key("resolvedAt")
		{
			object.insert("resolvedAt".into(), "<time>".into());
			object.insert("responseTimeMs".into(), 0.into());
		}
		let mut expected = golden.body.clone();
		prepare(&mut body);
		prepare(&mut expected);
		assert_eq!(status, golden.status, "status for {}", golden.input);
		assert_eq!(
			serde_json::to_string_pretty(&body).unwrap(),
			serde_json::to_string_pretty(&expected).unwrap(),
			"body for {}",
			golden.input
		);
	}
}
