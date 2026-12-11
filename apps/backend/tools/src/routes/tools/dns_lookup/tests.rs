//! `dns-lookup.test.ts`, plus golden comparisons against TS outputs on the
//! shared fixtures.

use std::{future::Future, net::IpAddr};

use reloop_dns::{Lookup, MxRecord, SoaRecord};
use serde_json::Value;

use super::{
	controller,
	service::{
		AddressRecord, CaaRecord, LookupDns, SrvRecord, parse_query_input, perform_dns_lookup,
	},
};
use crate::routes::tools::auth_checker::dns::fixture::{
	FixtureDns, assert_golden, fixtures, goldens, input_str, outcome,
};

struct Fixture(FixtureDns);

fn ready<T: Send>(value: T) -> impl Future<Output = T> + Send {
	std::future::ready(value)
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
	&value[key]
}

impl LookupDns for Fixture {
	fn ptr(&self, ip: IpAddr) -> impl Future<Output = Lookup<String>> + Send {
		let key = self.0.record("PTR", &ip.to_string());
		ready(outcome(self.0.ptr.get(&key), Clone::clone))
	}

	fn ns(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		let key = self.0.record("NS", name);
		ready(outcome(self.0.ns.get(&key), Clone::clone))
	}

	fn a(&self, name: &str) -> impl Future<Output = Lookup<AddressRecord>> + Send {
		let key = self.0.record("A", name);
		ready(outcome(self.0.a.get(&key), |address| AddressRecord {
			address: address.clone(),
			ttl: None,
		}))
	}

	fn aaaa(&self, name: &str) -> impl Future<Output = Lookup<AddressRecord>> + Send {
		let key = self.0.record("AAAA", name);
		ready(outcome(self.0.aaaa.get(&key), |address| AddressRecord {
			address: address.clone(),
			ttl: None,
		}))
	}

	fn mx(&self, name: &str) -> impl Future<Output = Lookup<MxRecord>> + Send {
		let key = self.0.record("MX", name);
		ready(outcome(self.0.mx.get(&key), |mx| MxRecord {
			exchange: mx.exchange.clone(),
			priority: mx.priority,
		}))
	}

	fn txt(&self, name: &str) -> impl Future<Output = Lookup<Vec<String>>> + Send {
		let key = self.0.record("TXT", name);
		ready(outcome(self.0.txt.get(&key), Clone::clone))
	}

	fn cname(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		let key = self.0.record("CNAME", name);
		ready(outcome(self.0.cname.get(&key), Clone::clone))
	}

	fn soa(&self, name: &str) -> impl Future<Output = Lookup<SoaRecord>> + Send {
		let key = self.0.record("SOA", name);
		let n = |v: &Value, k: &str| field(v, k).as_u64().unwrap_or_default();
		ready(outcome(self.0.soa.get(&key), |v| SoaRecord {
			nsname: field(v, "nsname").as_str().unwrap_or_default().into(),
			hostmaster: field(v, "hostmaster").as_str().unwrap_or_default().into(),
			serial: n(v, "serial") as u32,
			refresh: n(v, "refresh") as i32,
			retry: n(v, "retry") as i32,
			expire: n(v, "expire") as i32,
			minttl: n(v, "minttl") as u32,
		}))
	}

	fn caa(&self, name: &str) -> impl Future<Output = Lookup<CaaRecord>> + Send {
		let key = self.0.record("CAA", name);
		ready(outcome(self.0.caa.get(&key), |v| CaaRecord {
			critical: field(v, "critical").as_u64().unwrap_or_default() as u8,
			tag: field(v, "tag").as_str().unwrap_or_default().into(),
			value: field(v, "value")
				.as_str()
				.unwrap_or_default()
				.as_bytes()
				.to_vec(),
		}))
	}

	fn srv(&self, name: &str) -> impl Future<Output = Lookup<SrvRecord>> + Send {
		let key = self.0.record("SRV", name);
		let n = |v: &Value, k: &str| field(v, k).as_u64().unwrap_or_default() as u16;
		ready(outcome(self.0.srv.get(&key), |v| SrvRecord {
			name: field(v, "name").as_str().unwrap_or_default().into(),
			port: n(v, "port"),
			priority: n(v, "priority"),
			weight: n(v, "weight"),
		}))
	}
}

/// TS pushed records in the order its parallel lookups finished, which is
/// not deterministic; compare record sets, keep everything else exact.
fn sort_records(body: &mut Value) {
	if let Some(records) = body.get_mut("records").and_then(Value::as_array_mut) {
		records.sort_by_key(|r| r.to_string());
	}
}

#[tokio::test]
async fn matches_ts_goldens() {
	for golden in goldens("dns-lookup") {
		let dns = Fixture(fixtures());
		let result = controller(
			&dns,
			input_str(&golden, "domain").unwrap_or_default(),
			input_str(&golden, "recordType"),
		)
		.await;
		assert_golden(result, &golden, sort_records);
	}
}

#[test]
fn parses_query_input_like_ts() {
	let parse = |q: &str| parse_query_input(q);
	assert_eq!(parse("example.com"), ("example.com".into(), "ANY".into()));
	assert_eq!(parse("a:ohraya.com"), ("ohraya.com".into(), "A".into()));
	assert_eq!(parse("mx:google.com"), ("google.com".into(), "MX".into()));
	assert_eq!(
		parse("dmarc:example.com"),
		("_dmarc.example.com".into(), "TXT".into())
	);
	assert_eq!(
		parse("DMARC:_dmarc.example.com"),
		("_dmarc.example.com".into(), "TXT".into())
	);
	assert_eq!(
		parse("https://reloop.sh/"),
		("reloop.sh".into(), "ANY".into())
	);
	assert_eq!(parse("a:"), ("a:".into(), "ANY".into()));
	assert_eq!(parse("foo:bar.com"), ("foo:bar.com".into(), "ANY".into()));
	assert_eq!(parse("ptr:1.2.3.4"), ("1.2.3.4".into(), "PTR".into()));
	assert_eq!(
		parse("Bücher.de."),
		("xn--bcher-kva.de".into(), "ANY".into())
	);
}

#[tokio::test]
async fn empty_target_is_a_500_like_ts() {
	let dns = Fixture(fixtures());
	let error = controller(&dns, "   ", None).await.unwrap_err();
	assert_eq!(error.status.as_u16(), 500);
	assert_eq!(error.body.message, "Internal server error");
	assert!(dns.0.queried().is_empty());
}

/// ANY asks 9 names; a typed query 3 (NS, the type, DMARC); PTR 1.
#[tokio::test]
async fn lookups_are_bounded() {
	for (query, record_type, expected) in [
		("dns.example", None, 9),
		("dns.example", Some("MX"), 3),
		("srv:_sip._tcp.dns.example", None, 3),
		("1.1.1.1", None, 1),
		("ptr:dns.example", None, 0),
	] {
		let dns = Fixture(fixtures());
		perform_dns_lookup(&dns, query, record_type).await;
		assert_eq!(dns.0.queried().len(), expected, "{query}");
	}
}

/// `performDnsLookup & Controller` (live; skipped without outbound DNS).
#[tokio::test]
async fn live_lookups() {
	let resolver = reloop_dns::DnsResolver::public();
	if resolver.txt("cloudflare.com").await.failed() {
		eprintln!("skipping: no outbound DNS");
		return;
	}
	let dns = super::service::PublicLookup::new(&resolver);
	let result = perform_dns_lookup(&dns, "cloudflare.com", None).await;
	assert_eq!(result.domain, "cloudflare.com");
	assert!(!result.records.is_empty());
	assert!(result.summary.has_a);
	assert!(!result.diagnostics.is_empty());

	let mx = perform_dns_lookup(&dns, "google.com", Some("MX")).await;
	assert_eq!(mx.record_type, "MX");
	assert!(!mx.records.is_empty());
	assert!(mx.records.iter().all(|r| r.kind == "MX"));

	let ptr = perform_dns_lookup(&dns, "1.1.1.1", None).await;
	assert_eq!(ptr.record_type, "PTR");
	assert_eq!(ptr.records.first().map(|r| r.kind.as_str()), Some("PTR"));

	// A private answer never comes back (localtest.me is 127.0.0.1).
	let private = perform_dns_lookup(&dns, "a:localtest.me", None).await;
	assert!(private.records.is_empty(), "{:?}", private.records);
}

#[tokio::test]
async fn http_input_errors_match_ts() {
	use crate::routes::tools::auth_checker::tests::call;
	assert_eq!(call("POST", "/v1/dns-lookup", Some("{}")).await.0, 422);
	assert_eq!(
		call(
			"POST",
			"/v1/dns-lookup",
			Some(r#"{"domain":"x.com","recordType":"mx"}"#)
		)
		.await
		.0,
		422
	);
	let (status, body) = call("POST", "/v1/dns-lookup", Some(r#"{"domain":"  "}"#)).await;
	assert_eq!(status, 500);
	assert_eq!(body["message"], "Internal server error");
	assert_eq!(call("GET", "/v1/dns-lookup", None).await.0, 422);
	for route in ["/v1/spoof-checker", "/v1/who-sends"] {
		let (status, body) = call("POST", route, Some(r#"{"domain":" "}"#)).await;
		assert_eq!(status, 400, "{route}");
		assert_eq!(body["message"], "Domain parameter is required.");
		let (status, body) = call("POST", route, Some(r#"{"domain":"ceo@192.0.2.1"}"#)).await;
		assert_eq!(status, 400, "{route}");
		assert!(body["message"].as_str().unwrap().contains("IP address"));
		assert_eq!(call("POST", route, Some("{}")).await.0, 422);
		assert_eq!(call("GET", &format!("{route}?domain="), None).await.0, 422);
	}
}
