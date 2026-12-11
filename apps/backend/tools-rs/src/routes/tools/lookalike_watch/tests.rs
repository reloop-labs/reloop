//! Parity with the TS lookalike service (`testdata/lookalike.golden.json`:
//! `generateLookalikeCandidates`, `toRegistrableDomain` /
//! `cleanDomainInput`, `evaluateLookalikes`) and the scan's DNS behaviour.

use std::{
	collections::HashMap,
	sync::{
		Mutex,
		atomic::{AtomicUsize, Ordering},
	},
	time::Duration,
};

use serde_json::{Value, json};

use super::{
	Answer, LookalikeHit, LookalikeVerdict, MAX_CANDIDATES, MAX_IN_FLIGHT, ProbeDns, Question,
	candidates::{Trick, clean_domain_input, generate, to_registrable_domain},
	evaluate, scan,
};

const GOLDEN: &str = include_str!("testdata/lookalike.golden.json");

fn golden() -> Value {
	serde_json::from_str(GOLDEN).unwrap()
}

#[test]
fn candidates_match_ts_golden() {
	let golden = golden();
	for (domain, want) in golden["candidates"].as_object().unwrap() {
		let got: Vec<Value> = generate(domain, MAX_CANDIDATES)
			.into_iter()
			.map(|c| json!({"name": c.name, "unicodeName": c.unicode_name, "trick": c.trick}))
			.collect();
		assert_eq!(
			serde_json::to_string(&got).unwrap(),
			serde_json::to_string(want).unwrap(),
			"candidates for {domain}"
		);
	}
}

#[test]
fn registrable_domains_match_ts_golden() {
	let golden = golden();
	for (raw, want) in golden["registrable"].as_object().unwrap() {
		assert_eq!(
			clean_domain_input(raw),
			want["cleaned"].as_str().unwrap(),
			"cleanDomainInput({raw:?})"
		);
		match to_registrable_domain(raw) {
			Ok((registrable, _)) => assert_eq!(
				registrable,
				want["ok"]["registrableDomain"]
					.as_str()
					.unwrap_or("<error>"),
				"toRegistrableDomain({raw:?})"
			),
			Err(message) => assert_eq!(message, want["err"], "toRegistrableDomain({raw:?})"),
		}
	}
}

#[test]
fn reports_match_ts_golden() {
	let golden = golden();
	let hits: Vec<LookalikeHit> = serde_json::from_value(json!([
		{ "name": "acme.io", "unicodeName": null, "trick": "tld", "registered": true, "mailCapable": false, "mx": false, "spf": false },
		{ "name": "acme-login.com", "unicodeName": null, "trick": "affix", "registered": true, "mailCapable": true, "mx": true, "spf": true },
		{ "name": "acme.co", "unicodeName": null, "trick": "tld", "registered": true, "mailCapable": true, "mx": false, "spf": true },
		{ "name": "xn--cme-7cd.com", "unicodeName": "аcme.com", "trick": "homoglyph", "registered": true, "mailCapable": false, "mx": false, "spf": false },
		{ "name": "acm.com", "unicodeName": null, "trick": "typo", "registered": true, "mailCapable": false, "mx": false, "spf": false },
	]))
	.unwrap();
	let at = "2026-01-01T00:00:00.000Z".to_string();
	let parked: Vec<_> = hits.iter().filter(|h| !h.mail_capable).cloned().collect();
	for (name, report) in [
		(
			"mail",
			evaluate("www.acme.com", "acme.com", hits, 65, 123, at.clone()),
		),
		(
			"parked",
			evaluate("acme.com", "acme.com", parked, 65, 5, at.clone()),
		),
		("clear", evaluate("acme.com", "acme.com", vec![], 63, 7, at)),
	] {
		assert_eq!(
			serde_json::to_string(&report).unwrap(),
			serde_json::to_string(&golden["reports"][name]).unwrap(),
			"{name}"
		);
	}
}

/// `test/lookalike-watch.test.ts`.
#[test]
fn ts_unit_cases() {
	let names: Vec<String> = generate("acme.com", 65)
		.into_iter()
		.map(|c| c.name)
		.collect();
	for want in [
		"acme.io",
		"acme.co",
		"acme.net",
		"acme-login.com",
		"acme-support.com",
		"login-acme.com",
		"acrne.com",
	] {
		assert!(names.contains(&want.to_string()), "{want}");
	}
	assert!(!names.contains(&"acme.com".to_string()));
	assert!(names.len() <= 65);
	let uk: Vec<String> = generate("acme.co.uk", 65)
		.into_iter()
		.map(|c| c.name)
		.collect();
	assert!(uk.contains(&"acme.com".to_string()));
	assert!(uk.contains(&"acme-login.co.uk".to_string()));
	assert!(!uk.contains(&"acme.co.uk".to_string()));
	assert!(
		generate("acme.com", 65)
			.iter()
			.any(|c| c.trick == Trick::Homoglyph && c.unicode_name.is_some())
	);
}

/// Answers from a table; counts queries and the most in flight at once.
#[derive(Default)]
struct FakeProbe {
	answers: HashMap<(String, &'static str), Answer>,
	nx: Vec<String>,
	queries: AtomicUsize,
	in_flight: AtomicUsize,
	max_in_flight: AtomicUsize,
	asked: Mutex<Vec<String>>,
}

impl ProbeDns for FakeProbe {
	async fn ask(&self, name: &str, question: Question) -> Answer {
		self.queries.fetch_add(1, Ordering::SeqCst);
		let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
		self.max_in_flight.fetch_max(now, Ordering::SeqCst);
		tokio::time::sleep(Duration::from_millis(2)).await;
		self.in_flight.fetch_sub(1, Ordering::SeqCst);
		self.asked
			.lock()
			.unwrap()
			.push(format!("{name} {question:?}"));
		let key = match question {
			Question::Ns => "ns",
			Question::A => "a",
			Question::Mx => "mx",
			Question::Spf => "spf",
		};
		if self.nx.iter().any(|n| n == name) {
			return Answer::NxDomain;
		}
		self.answers
			.get(&(name.to_string(), key))
			.copied()
			.unwrap_or(Answer::Nothing)
	}
}

#[tokio::test]
async fn scan_bounds_queries_and_skips_missing_names() {
	let mut probe = FakeProbe::default();
	let candidates = generate("acme.com", MAX_CANDIDATES);
	// Every candidate but three does not exist.
	probe.nx = candidates
		.iter()
		.map(|c| c.name.clone())
		.filter(|n| !["acme.io", "acme-login.com", "acme.net"].contains(&n.as_str()))
		.collect();
	probe.answers.insert(("acme.io".into(), "a"), Answer::Found);
	probe
		.answers
		.insert(("acme-login.com".into(), "mx"), Answer::Found);
	probe
		.answers
		.insert(("acme-login.com".into(), "ns"), Answer::Found);

	let report = scan(&probe, "acme.com", "acme.com").await;
	assert_eq!(report.scanned, candidates.len());
	assert_eq!(report.verdict, LookalikeVerdict::MailTwins);
	let names: Vec<&str> = report.hits.iter().map(|h| h.name.as_str()).collect();
	assert_eq!(names, ["acme-login.com", "acme.io"]);
	assert!(report.hits[0].mx && !report.hits[0].spf);

	// One NS query per missing candidate, four for each existing one.
	assert_eq!(
		probe.queries.load(Ordering::SeqCst),
		candidates.len() - 3 + 3 * 4
	);
	assert!(probe.max_in_flight.load(Ordering::SeqCst) <= MAX_IN_FLIGHT);
	assert!(probe.max_in_flight.load(Ordering::SeqCst) > 1);
}

#[tokio::test]
async fn clear_scan_has_no_hits() {
	let probe = FakeProbe::default();
	let report = scan(&probe, "obscuredomain999.com", "obscuredomain999.com").await;
	assert_eq!(report.verdict, LookalikeVerdict::ClearScan);
	assert_eq!(report.headline, "No common lookalikes in this scan");
	assert!(report.hits.is_empty());
}

#[test]
fn invalid_input_is_refused_before_dns() {
	assert_eq!(
		to_registrable_domain("1.2.3.4").unwrap_err(),
		super::candidates::INVALID_DOMAIN
	);
	assert!(to_registrable_domain("https://").is_err());
}
