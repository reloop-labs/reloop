//! Golden tests: `testdata/golden.json` holds `checkBimiController` and
//! `inspectSvgTinyPs` outputs recorded from the TS service for fixed DNS
//! fixtures (logo fetch off, as TS `fetchLogo: false`).

use std::{collections::HashMap, future::Future, sync::Mutex};

use reloop_dns::{DnsFailure, Lookup};
use reloop_webhook_delivery::http::ErrorKind;
use serde_json::Value;

use super::{
	fetch::tests::{FakeTransport, error, response},
	*,
};

#[derive(Default)]
struct FakeDns {
	txt: HashMap<String, Lookup<String>>,
	exists: Option<bool>,
	asked: Mutex<Vec<String>>,
}

impl BimiDns for FakeDns {
	fn txt(&self, name: &str) -> impl Future<Output = Lookup<String>> + Send {
		self.asked.lock().unwrap().push(name.to_string());
		let found = self.txt.get(name).cloned().unwrap_or(Lookup::NxDomain);
		async move { found }
	}

	fn domain_exists(&self, _domain: &str) -> impl Future<Output = Option<bool>> + Send {
		let exists = self.exists;
		async move { exists }
	}
}

fn fake(scenario: &Value) -> FakeDns {
	let mut dns = FakeDns {
		exists: match scenario.get("exists") {
			None => Some(true),
			Some(Value::Bool(b)) => Some(*b),
			Some(_) => None,
		},
		..FakeDns::default()
	};
	for (name, value) in scenario["zone"].as_object().unwrap() {
		let lookup = match value {
			Value::String(_) => Lookup::Failed(DnsFailure::Timeout),
			Value::Array(records) => Lookup::Answer(
				records
					.iter()
					.map(|r| r.as_str().unwrap().to_string())
					.collect(),
			),
			_ => unreachable!(),
		};
		dns.txt.insert(name.clone(), lookup);
	}
	dns
}

fn golden() -> Value {
	serde_json::from_str(include_str!("testdata/golden.json")).unwrap()
}

#[tokio::test]
async fn matches_the_ts_outputs() {
	let golden = golden();
	for scenario in golden["scenarios"].as_array().unwrap() {
		let name = scenario["name"].as_str().unwrap();
		let dns = fake(scenario);
		let domain = validate(scenario["domain"].as_str().unwrap()).unwrap();
		let outcome = check::<_, FakeTransport>(&dns, None, &domain).await;
		match scenario.get("error") {
			Some(want) => {
				let error = outcome.unwrap_err();
				assert_eq!(
					error.status.as_u16(),
					want["status"].as_u64().unwrap() as u16,
					"{name}"
				);
				assert_eq!(
					error.body.message,
					want["message"].as_str().unwrap(),
					"{name}"
				);
				assert_eq!(error.body.why.as_deref(), want["why"].as_str(), "{name}");
			}
			None => {
				let got = serde_json::to_value(outcome.unwrap()).unwrap();
				assert_eq!(got, scenario["result"], "{name}");
			}
		}
	}
}

#[test]
fn svg_heuristics_match_the_ts_outputs() {
	let golden = golden();
	for case in golden["svgs"].as_array().unwrap() {
		let svg = case["svg"].as_str().unwrap();
		let result = svg::inspect(svg);
		let want = &case["result"];
		assert_eq!(result.ok, want["ok"].as_bool().unwrap(), "{svg}");
		let issues: Vec<Value> = result
			.issues
			.iter()
			.map(|i| {
				let mut v =
					serde_json::json!({"status": i.status, "code": i.code, "detail": i.detail});
				if let Some(fix) = i.fix {
					v["fix"] = fix.into();
				}
				v
			})
			.collect();
		assert_eq!(Value::Array(issues), want["issues"], "{svg}");
	}
}

#[test]
fn input_validation() {
	assert_eq!(
		validate("  ").unwrap_err().body.message,
		"No domain provided"
	);
	assert_eq!(
		validate("localhost").unwrap_err().body.message,
		"Invalid domain"
	);
	// As in TS: an IPv4 literal has LDH labels, so it passes the domain check.
	assert_eq!(validate("1.2.3.4:80").unwrap(), "1.2.3.4");
	assert_eq!(
		validate("a b.com").unwrap_err().body.message,
		"Invalid domain"
	);
	assert_eq!(
		validate("https://Brand.Example.com/x").unwrap(),
		"brand.example.com"
	);
}

#[tokio::test]
async fn fetches_and_inspects_the_logo() {
	let mut dns = FakeDns::default();
	dns.txt.insert(
		"default._bimi.brand.com".into(),
		Lookup::Answer(vec![
			"v=BIMI1; l=https://brand.com/logo.svg; a=https://brand.com/vmc.pem".into(),
		]),
	);
	dns.txt.insert(
		"_dmarc.brand.com".into(),
		Lookup::Answer(vec!["v=DMARC1; p=reject".into()]),
	);
	let mut transport = FakeTransport::default();
	transport.responses.insert(
		"https://brand.com/logo.svg".into(),
		Ok(response(
			200,
			&[("content-type", "text/plain")],
			r#"<svg viewBox="0 0 10 20"><image href="https://x/a.png"/></svg>"#,
		)),
	);
	let result = check(&dns, Some(&transport), "brand.com").await.unwrap();
	assert!(result.logo.fetched);
	assert_eq!(result.logo.content_type.as_deref(), Some("text/plain"));
	assert_eq!(result.logo.tiny_ps_ok, Some(false));
	let logo_rows: Vec<(&str, &str)> = result
		.checks
		.iter()
		.filter(|c| c.label == "Logo file")
		.map(|c| (c.id.as_str(), c.detail.as_str()))
		.collect();
	assert_eq!(
		logo_rows,
		[
			(
				"logo-5",
				"Logo Content-Type is \"text/plain\"; expected image/svg+xml."
			),
			("logo-6", "SVG references an external resource."),
			("logo-7", "viewBox is 10×20; BIMI logos should be square."),
		]
	);
	assert_eq!(result.verdict, CheckStatus::Fail);
	// The VMC (a=) is validated as a URL only, never fetched.
	assert_eq!(transport.requests.lock().unwrap().len(), 1);

	transport.responses.insert(
		"https://brand.com/logo.svg".into(),
		Err(error(
			ErrorKind::Ssrf,
			"Outbound request to private/local IP address 10.0.0.1 is blocked",
		)),
	);
	let result = check(&dns, Some(&transport), "brand.com").await.unwrap();
	assert!(!result.logo.fetched);
	assert_eq!(
		result.logo.issues[0].detail,
		"Host resolved to a private or blocked address."
	);
	assert_eq!(result.verdict, CheckStatus::Warn);
}

#[tokio::test]
async fn retries_a_failed_lookup_once() {
	let mut dns = FakeDns::default();
	dns.txt.insert(
		"default._bimi.down.com".into(),
		Lookup::Failed(DnsFailure::ServFail),
	);
	let error = check::<_, FakeTransport>(&dns, None, "down.com")
		.await
		.unwrap_err();
	assert_eq!(error.status.as_u16(), 503);
	let asked = dns.asked.lock().unwrap();
	assert_eq!(
		asked
			.iter()
			.filter(|n| *n == "default._bimi.down.com")
			.count(),
		2
	);
}
