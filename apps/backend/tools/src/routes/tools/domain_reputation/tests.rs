//! Golden tests: `testdata/golden.json` holds `checkDomainReputation`
//! outputs recorded from the TS service with its lookups mocked (auth
//! reports from the auth-checker goldens, domain-age reports from the
//! domain-age goldens, per-list DNSBL answers, A/NS/PTR and a TLS peer).

use std::future::Future;

use serde_json::Value;

use super::*;
use crate::routes::tools::blocklist_check::providers::DOMAIN_PROVIDERS;

fn golden() -> Value {
	serde_json::from_str(include_str!("testdata/golden.json")).unwrap()
}

fn lists(spec: &Value) -> Vec<DnsblItemResult> {
	DOMAIN_PROVIDERS
		.iter()
		.map(|provider| {
			let entry = spec.get(provider.id);
			let status = entry.and_then(|e| e[0].as_str()).unwrap_or("not_listed");
			let code = entry.and_then(|e| e.get(1)).and_then(Value::as_str);
			let mut item = query::skipped(provider, "");
			item.error = None;
			item.status = match status {
				"listed" => ListingStatus::Listed,
				"error" => ListingStatus::Error,
				"skipped" => ListingStatus::Skipped,
				_ => ListingStatus::NotListed,
			};
			item.is_listed = item.status == ListingStatus::Listed;
			item.response_codes = code.map(|c| vec![c.to_string()]).unwrap_or_default();
			item
		})
		.collect()
}

fn health(scenario: &Value) -> DnsHealth {
	let strings = |v: &Value| -> Vec<String> {
		v.as_array()
			.map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
			.unwrap_or_default()
	};
	let ssl = match scenario.get("ssl") {
		Some(Value::Object(ssl)) => {
			let days = ssl["days"].as_i64().unwrap();
			let authorized = ssl
				.get("authorized")
				.and_then(Value::as_bool)
				.unwrap_or(true);
			let issuer = &ssl["issuer"];
			SslInfo {
				valid: authorized && days > 0,
				days_remaining: Some(days),
				issuer: Some(
					issuer
						.get("O")
						.or_else(|| issuer.get("CN"))
						.and_then(Value::as_str)
						.unwrap_or("Unknown")
						.to_string(),
				),
			}
		}
		_ => SslInfo::default(),
	};
	DnsHealth {
		a_records: strings(&scenario["a"]),
		ns_records: strings(&scenario["ns"]),
		has_ptr: scenario["ptr"].as_bool().unwrap()
			&& !scenario["a"].as_array().unwrap().is_empty(),
		ssl,
	}
}

#[test]
fn scores_match_the_ts_outputs() {
	let golden = golden();
	let inputs = &golden["inputs"];
	for case in golden["scenarios"].as_array().unwrap() {
		let scenario = &case["scenario"];
		let name = scenario["name"].as_str().unwrap();
		let auth: Option<DomainAuthReport> = scenario["auth"]
			.as_str()
			.map(|key| serde_json::from_value(inputs["auths"][key].clone()).unwrap());
		let age: Option<DomainAgeReport> = scenario["age"]
			.as_str()
			.map(|key| serde_json::from_value(inputs["ages"][key].clone()).unwrap());
		let result = assemble(
			scenario["domain"].as_str().unwrap(),
			auth.as_ref(),
			age.as_ref(),
			&lists(&scenario["lists"]),
			health(scenario),
		);
		let mut got = serde_json::to_value(&result).unwrap();
		let object = got.as_object_mut().unwrap();
		object.shift_remove("resolvedAt");
		object.shift_remove("responseTimeMs");
		assert_eq!(
			serde_json::to_string(&got).unwrap(),
			serde_json::to_string(&case["result"]).unwrap(),
			"{name}"
		);
	}
}

#[test]
fn normalizes_and_validates_like_ts() {
	assert_eq!(normalize_domain("https://reloop.sh/tools"), "reloop.sh");
	assert_eq!(normalize_domain("HTTP://WWW.STRIPE.COM/"), "stripe.com");
	assert_eq!(normalize_domain("  github.com:443  "), "github.com");
	assert_eq!(normalize_domain("example.com?query=1"), "example.com");
	assert_eq!(normalize_domain("domain.com."), "domain.com");
	for good in ["reloop.sh", "sub.domain.co.uk", "google.com"] {
		assert!(is_valid_domain(good), "{good}");
	}
	for bad in [
		"",
		"nodot",
		"invalid_domain.com",
		"-invalid.com",
		"127.1",
		"0x7f.1",
		"printer.local",
		"svc.cluster.local",
		"metadata.google.internal",
	] {
		assert!(!is_valid_domain(bad), "{bad}");
	}
	assert_eq!(
		validate("   ").unwrap_err().body.message,
		"No domain provided"
	);
	assert_eq!(
		validate("not_a_domain").unwrap_err().body.message,
		"Invalid domain"
	);
	assert_eq!(validate("1.2.3.4").unwrap_err().status.as_u16(), 400);
}

struct Fixed {
	health: DnsHealth,
	asked: std::sync::Mutex<Vec<String>>,
}

impl ReputationLookups for Fixed {
	fn auth(&self, domain: &str) -> impl Future<Output = Option<DomainAuthReport>> + Send {
		self.asked.lock().unwrap().push(format!("auth {domain}"));
		async { None }
	}
	fn age(&self, domain: &str) -> impl Future<Output = Option<DomainAgeReport>> + Send {
		self.asked.lock().unwrap().push(format!("age {domain}"));
		async { None }
	}
	fn domain_lists(&self, domain: &str) -> impl Future<Output = Vec<DnsblItemResult>> + Send {
		self.asked.lock().unwrap().push(format!("lists {domain}"));
		async { lists(&Value::Object(Default::default())) }
	}
	fn dns_health(&self, _domain: &str) -> impl Future<Output = DnsHealth> + Send {
		let health = self.health.clone();
		async move { health }
	}
}

#[tokio::test]
async fn check_fans_out_and_stamps_the_time() {
	let lookups = Fixed {
		health: DnsHealth::default(),
		asked: Default::default(),
	};
	let result = check(&lookups, "example.com").await;
	assert_eq!(result.domain, "example.com");
	assert!(result.resolved_at.ends_with('Z'));
	let mut asked = lookups.asked.lock().unwrap().clone();
	asked.sort();
	assert_eq!(
		asked,
		["age example.com", "auth example.com", "lists example.com"]
	);
	// No auth, no age, clean lists, no DNS: the TS floor.
	assert_eq!((result.score, result.grade.as_str()), (40, "D"));
}
