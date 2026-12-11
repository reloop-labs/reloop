//! `auth-checker.test.ts`, plus golden comparisons against TS outputs on
//! the shared DNS fixtures and the route's input handling.

use std::{sync::Arc, time::Duration};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_dns::{DnsResolver, Lookup, MxRecord};
use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};
use serde_json::Value;
use tower::ServiceExt;

use super::{
	controller,
	dns::{
		AuthDns,
		fixture::{assert_golden, fixtures, goldens, input_str},
	},
	service::*,
};
use crate::{app, config::Config, state::AppState};

#[test]
fn clean_domain_input_strips_protocols_and_paths() {
	assert_eq!(clean_domain_input("https://stripe.com/docs"), "stripe.com");
	assert_eq!(clean_domain_input("HTTP://GOOGLE.COM/"), "google.com");
	assert_eq!(clean_domain_input("  apple.com.  "), "apple.com");
	assert_eq!(clean_domain_input("bücher.de"), "xn--bcher-kva.de");
	assert_eq!(clean_domain_input("1.2.3.4"), "1.2.3.4");
	assert_eq!(clean_domain_input("0x7f.1"), "0x7f.1");
	assert_eq!(validate_domain("::1"), Err(InvalidDomain));
	assert_eq!(validate_domain(" / "), Err(InvalidDomain));
}

#[test]
fn parse_spf_record_counts_mechanisms() {
	let result =
		parse_spf_record("v=spf1 ip4:192.0.2.1 include:_spf.google.com include:mailgun.org ~all");
	assert_eq!(result.qualifier, "~all");
	assert_eq!(result.lookup_count, 2);
	assert_eq!(result.includes, ["_spf.google.com", "mailgun.org"]);
	assert_eq!(result.ip4, ["192.0.2.1"]);
	assert!(result.warnings.is_empty());
}

#[test]
fn parse_spf_record_flags_more_than_ten_lookups() {
	let result = parse_spf_record(
		"v=spf1 include:a.com include:b.com include:c.com include:d.com include:e.com include:f.com include:g.com include:h.com include:i.com include:j.com include:k.com -all",
	);
	assert_eq!(result.lookup_count, 11);
	assert!(
		result
			.warnings
			.iter()
			.any(|w| w.contains("exceeding the RFC 7208 limit"))
	);
}

#[test]
fn parse_spf_record_flags_plus_all() {
	let result = parse_spf_record("v=spf1 +all");
	assert_eq!(result.qualifier, "+all");
	assert!(result.warnings.iter().any(|w| w.contains("allows ANY IP")));
	// The TS quirks are kept: a bare `all` counts as an `a` lookup, a
	// qualified `~include:` does not.
	let quirks = parse_spf_record("v=spf1 all ~include:x.com MX:y.com");
	assert_eq!(quirks.lookup_count, 2);
	assert!(quirks.includes.is_empty());
}

#[test]
fn parse_dmarc_record_reads_policy_reports_and_alignment() {
	let result = parse_dmarc_record(
		"v=DMARC1; p=reject; sp=reject; pct=100; rua=mailto:dmarc-reports@stripe.com,mailto:reloop@dmarc.reloop.sh; aspf=s",
	);
	assert_eq!(result.policy.as_deref(), Some("reject"));
	assert_eq!(result.subdomain_policy.as_deref(), Some("reject"));
	assert_eq!(result.percentage, 100);
	assert_eq!(result.rua.len(), 2);
	assert_eq!(result.spf_alignment, "strict (s)");
	assert!(result.warnings.is_empty());

	let none = parse_dmarc_record("v=DMARC1; p=none; rua=mailto:admin@example.com");
	assert_eq!(none.policy.as_deref(), Some("none"));
	assert!(none.warnings.iter().any(|w| w.contains("p=none")));

	assert_eq!(
		parse_dmarc_record("v=DMARC1; p=reject; pct=0").percentage,
		100
	);
	assert_eq!(
		parse_dmarc_record("v=DMARC1; p=reject; pct=x").percentage,
		100
	);
	assert_eq!(
		parse_dmarc_record("v=DMARC1; p=reject; pct=25%").percentage,
		25
	);
}

#[test]
fn parse_dkim_record_estimates_key_length() {
	let key = format!("{:A<392}", "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA0Y");
	let result = parse_dkim_record(&format!("v=DKIM1; k=rsa; p={key}"));
	assert_eq!(result.algorithm, "rsa");
	assert!(result.key_length.unwrap() >= 2048);
	assert!(result.warnings.is_empty());

	let missing = parse_dkim_record("v=DKIM1; k=rsa;");
	assert_eq!(missing.public_key, None);
	assert!(
		missing
			.warnings
			.iter()
			.any(|w| w.contains("missing the public key"))
	);
	// `p=` (revoked) keeps the empty key and still warns.
	let revoked = parse_dkim_record("v=DKIM1; p=");
	assert_eq!(revoked.public_key.as_deref(), Some(""));
	assert_eq!(revoked.key_length, None);
	assert_eq!(parse_dkim_record("p=AAAA").key_length, Some(24));
}

/// Every TS output for the auth-checker fixtures, byte for byte.
#[tokio::test]
async fn matches_ts_goldens() {
	for golden in goldens("auth-checker") {
		let dns = fixtures();
		let result = controller(
			&dns,
			input_str(&golden, "domain").unwrap_or_default(),
			input_str(&golden, "selector"),
		)
		.await;
		assert_golden(result, &golden, |_| {});
	}
}

/// Answers by name; counts lookups; DKIM names answer after `delay`.
struct SlowDkim {
	inner: super::dns::fixture::FixtureDns,
	delays: Vec<(String, Duration)>,
}

impl AuthDns for SlowDkim {
	fn txt(
		&self,
		name: &str,
		deadline: Duration,
	) -> impl std::future::Future<Output = Lookup<Vec<String>>> + Send {
		let delay = self
			.delays
			.iter()
			.find(|(n, _)| n == name)
			.map(|(_, d)| *d)
			.unwrap_or_default();
		let answer = self.inner.txt(name, deadline);
		async move {
			tokio::time::sleep(delay).await;
			answer.await
		}
	}

	fn mx(
		&self,
		name: &str,
		deadline: Duration,
	) -> impl std::future::Future<Output = Lookup<MxRecord>> + Send {
		self.inner.mx(name, deadline)
	}
}

/// Selectors run concurrently, but the reported one is the first in list
/// order that has a key (what the sequential TS loop found), even when a
/// later selector answers sooner.
#[tokio::test]
async fn dkim_keeps_list_order() {
	let dns = SlowDkim {
		inner: fixtures(),
		delays: vec![
			(
				"google._domainkey.strong.example".into(),
				Duration::from_millis(80),
			),
			("default._domainkey.strong.example".into(), Duration::ZERO),
		],
	};
	let report = check_domain_auth(&dns, "strong.example", None)
		.await
		.unwrap();
	assert_eq!(report.dkim.selector.as_deref(), Some("google"));
	assert_eq!(report.dkim.key_length, Some(2048));
}

/// One request asks at most 5 + 12 names, all TXT/MX (never an address).
#[tokio::test]
async fn lookups_are_bounded() {
	let dns = fixtures();
	check_domain_auth(&dns, "nested.example", None)
		.await
		.unwrap();
	let queried = dns.queried();
	assert!(queried.len() <= 17, "{queried:?}");
	assert!(
		queried
			.iter()
			.all(|q| q.starts_with("TXT ") || q.starts_with("MX "))
	);
	let dns = fixtures();
	check_domain_auth(&dns, "odd.example", Some("custom"))
		.await
		.unwrap();
	assert_eq!(dns.queried().len(), 6);
	// Invalid input never reaches DNS.
	let dns = fixtures();
	assert!(check_domain_auth(&dns, "198.51.100.7", None).await.is_err());
	assert!(dns.queried().is_empty());
}

#[test]
fn scores_and_grades_match_ts() {
	let dns = fixtures();
	let report = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.unwrap()
		.block_on(check_domain_auth(&dns, "weak.example", None))
		.unwrap();
	// SPF published but '+all' (warn 20) + DMARC none 15 + unknown DKIM 10.
	assert_eq!(report.score, 45);
	assert_eq!(report.grade, "C");
	assert_eq!(report.verdict, AuthVerdict::Misconfigured);
}

/// `checkDomainAuth Integration` (live; skipped without outbound DNS).
#[tokio::test]
async fn live_google_com() {
	let dns = DnsResolver::public();
	if dns.txt("google.com").await.failed() {
		eprintln!("skipping: no outbound DNS");
		return;
	}
	let report = check_domain_auth(&dns, "google.com", None).await.unwrap();
	assert_eq!(report.domain, "google.com");
	assert!(report.score > 50, "{}", report.score);
	assert!(["A+", "A", "B"].contains(&report.grade.as_str()));
	assert!(report.mx.published);
	assert!(report.spf.published);
	assert!(report.dmarc.published);
}

// ---- HTTP: validation and errors that never touch DNS ----

fn app() -> Router {
	let mut config = Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	let state = AppState::new(Arc::new(config)).unwrap();
	app::build(
		state,
		RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap()),
	)
}

pub(crate) async fn call(method: &str, path: &str, body: Option<&str>) -> (StatusCode, Value) {
	let mut request = Request::builder()
		.method(method)
		.uri(format!("{}{path}", app::PREFIX))
		.header(header::USER_AGENT, "reloop-test/1.0");
	if body.is_some() {
		request = request.header(header::CONTENT_TYPE, "application/json");
	}
	let request = request
		.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
		.unwrap();
	let response = app().oneshot(request).await.unwrap();
	let status = response.status();
	let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	(
		status,
		serde_json::from_slice(&bytes).unwrap_or(Value::Null),
	)
}

#[tokio::test]
async fn http_input_errors_match_ts() {
	let route = "/v1/auth-checker";
	let (status, body) = call("POST", route, Some(r#"{"domain":"  "}"#)).await;
	assert_eq!(status, 400);
	assert_eq!(body["message"], "Domain parameter is required.");
	assert_eq!(body["code"], "bad_request");
	assert_eq!(body["link"], "https://reloop.sh/tools/auth-checker");

	let (status, body) = call("POST", route, Some(r#"{"domain":"192.0.2.1"}"#)).await;
	assert_eq!(status, 400);
	assert_eq!(body["message"], INVALID_DOMAIN_MESSAGE);

	for bad in [
		"{}",
		r#"{"domain":""}"#,
		r#"{"domain":5}"#,
		r#"{"domain":"x.com","selector":7}"#,
	] {
		let (status, body) = call("POST", route, Some(bad)).await;
		assert_eq!(status, 422, "{bad}");
		assert_eq!(body["code"], "validation_error");
	}
	let long_selector = format!(r#"{{"domain":"x.com","selector":"{}"}}"#, "s".repeat(101));
	assert_eq!(call("POST", route, Some(&long_selector)).await.0, 422);
	assert_eq!(call("POST", route, Some("{oops")).await.0, 400);
	let big = format!(r#"{{"domain":"{}"}}"#, "a".repeat(20 * 1024));
	assert_eq!(call("POST", route, Some(&big)).await.0, 413);

	let (status, body) = call("GET", route, None).await;
	assert_eq!(status, 400);
	assert_eq!(body["message"], "Domain parameter is required.");
	assert_eq!(call("GET", &format!("{route}?domain="), None).await.0, 422);
	assert_eq!(
		call("GET", &format!("{route}?domain=1.2.3.4"), None)
			.await
			.0,
		400
	);
}
