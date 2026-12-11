//! Golden tests: `testdata/golden.json` holds `evaluateColdDomain`,
//! `parseRdapResponse` and `rdapEndpointsForDomain` outputs recorded from
//! the TS service (TZ=UTC, `now` fixed).

use std::{collections::HashMap, future::Future};

use serde_json::Value;

use super::{
	evaluate::{NameserverKind, evaluate},
	rdap::{LookupStatus, endpoints, parse_js_date, parse_response},
	*,
};

fn golden() -> Value {
	serde_json::from_str(include_str!("testdata/golden.json")).unwrap()
}

fn status_kind(value: &Value) -> LookupStatus {
	match value.as_str().unwrap() {
		"found" => LookupStatus::Found,
		"not_found" => LookupStatus::NotFound,
		"no_rdap_service" => LookupStatus::NoRdapService,
		_ => LookupStatus::Error,
	}
}

fn opt(value: &Value) -> Option<String> {
	value.as_str().map(str::to_string)
}

fn strings(value: &Value) -> Vec<String> {
	value
		.as_array()
		.unwrap()
		.iter()
		.map(|v| v.as_str().unwrap().to_string())
		.collect()
}

fn rdap_from(value: &Value) -> ParsedRdap {
	ParsedRdap {
		status_kind: status_kind(&value["lookupStatus"]),
		created_at: opt(&value["createdAt"]),
		expires_at: opt(&value["expiresAt"]),
		updated_at: opt(&value["updatedAt"]),
		status: strings(&value["status"]),
		registrar: opt(&value["registrar"]),
		nameservers: strings(&value["nameservers"]),
	}
}

#[test]
fn verdicts_match_the_ts_outputs() {
	let now = parse_js_date("2026-12-11T10:30:00.000Z").unwrap();
	for case in golden()["reports"].as_array().unwrap() {
		let input = &case["input"];
		let email: EmailSetup = serde_json::from_value(input["emailSetup"].clone()).unwrap();
		let nameservers: Nameservers =
			serde_json::from_value(input["nameservers"].clone()).unwrap();
		let report = evaluate(EvaluateInput {
			domain: input["domain"].as_str().unwrap().into(),
			registrable_domain: input["registrableDomain"].as_str().unwrap().into(),
			now,
			rdap: rdap_from(&input["rdap"]),
			email_setup: email,
			nameservers,
			response_time_ms: 12,
			resolved_at: "2026-12-11T10:30:00.000Z".into(),
		});
		let got = serde_json::to_string(&report).unwrap();
		let want = serde_json::to_string(&case["report"]).unwrap();
		assert_eq!(got, want, "{}", input["domain"]);
	}
}

#[test]
fn rdap_parsing_matches_the_ts_outputs() {
	for case in golden()["parsed"].as_array().unwrap() {
		let want = rdap_from(&case["result"]);
		assert_eq!(
			parse_response(&case["body"]).unwrap(),
			want,
			"{}",
			case["body"]
		);
	}
}

#[test]
fn endpoints_match_the_ts_outputs() {
	let bootstrap: HashMap<String, String> = [
		("com", "https://rdap.verisign.com/com/v1/"),
		("br", "https://rdap.registro.br/"),
		("jp", "https://rdap.jprs.jp/"),
	]
	.into_iter()
	.map(|(k, v)| (k.to_string(), v.to_string()))
	.collect();
	for case in golden()["endpoints"].as_array().unwrap() {
		let domain = case["domain"].as_str().unwrap();
		assert_eq!(
			endpoints(domain, &bootstrap),
			strings(&case["urls"]),
			"{domain}"
		);
	}
}

#[test]
fn registrable_domains_and_refusals() {
	assert_eq!(
		registrable_domain("https://www.Google.com/x").unwrap(),
		"google.com"
	);
	assert_eq!(
		registrable_domain("mail.example.co.uk").unwrap(),
		"example.co.uk"
	);
	assert_eq!(
		registrable_domain("example.com:443").unwrap(),
		"example.com"
	);
	for bad in ["1.2.3.4", "::1", "localhost", "a b.com", "x.com:abc"] {
		let error = registrable_domain(bad).unwrap_err();
		assert_eq!(error.status.as_u16(), 400, "{bad}");
		assert_eq!(error.body.message, INVALID_MESSAGE);
		assert_eq!(error.body.link, LINK);
	}
}

struct FakeLookups {
	rdap: ParsedRdap,
	ns: Vec<String>,
}

impl AgeLookups for FakeLookups {
	fn rdap(&self, _domain: &str) -> impl Future<Output = ParsedRdap> + Send {
		let rdap = self.rdap.clone();
		async move { rdap }
	}

	async fn auth(&self, _domain: &str) -> Option<DomainAuthReport> {
		None
	}

	fn ns(&self, _domain: &str) -> impl Future<Output = Vec<String>> + Send {
		let ns = self.ns.clone();
		async move { ns }
	}
}

#[tokio::test]
async fn falls_back_to_rdap_nameservers_and_measures_the_registered_domain() {
	let mut rdap = ParsedRdap::empty(LookupStatus::Found);
	rdap.created_at = Some("2000-01-01T00:00:00.000Z".into());
	rdap.nameservers = vec!["ns1.sedoparking.com".into()];
	let lookups = FakeLookups {
		rdap,
		ns: Vec::new(),
	};
	let report = check_domain_age(&lookups, "WWW.Example.com").await.unwrap();
	assert_eq!(report.domain, "www.example.com");
	assert_eq!(report.registrable_domain, "example.com");
	assert_eq!(report.nameservers.hosts, ["ns1.sedoparking.com"]);
	assert_eq!(report.nameservers.kind, NameserverKind::Parking);
	assert_eq!(
		report.warnings[0],
		"Age is measured for example.com (the registered domain). www.example.com does not have a separate registration date."
	);
	assert!(
		report
			.warnings
			.contains(&"No SPF or DMARC records published.".to_string())
	);
	assert_eq!(report.registry.tld.as_deref(), Some("com"));
}
