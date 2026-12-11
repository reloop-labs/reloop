//! Golden comparisons against the TS service (`testdata/`, captured by
//! `testdata/capture.ts` from mailparser and the TS analyzers with fixed
//! DNS answers and a stub link transport), the ports of
//! `deliverability-test.test.ts`, and the abuse bounds.

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock},
	time::Instant,
};

use axum::{
	Router,
	body::{Body, to_bytes},
	http::{Request, StatusCode, header},
};
use reloop_service::{cache::Redis, middleware::rate_limit::RateLimit};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{
	analyzer::{
		self, Network, body, content,
		dns::fixture::{FixtureDns, Fixtures},
		links::{self, probe_url, stub::StubProber},
		score::{Categorized, compute_score},
	},
	html::html_to_text,
	mime::{ParsedEmail, parse_mime},
	report::{CategoryResult, CheckStatus, Session, SessionStatus},
	session::{
		memory::MemoryStore, normalize_token, poll_session, process_inbound, store_session,
		token_candidates, tokens_match,
	},
};
use crate::{
	app, config::Config, routes::tools::blocklist_check::query::tests::FakeDnsbl, state::AppState,
};

static CORPUS: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("testdata/corpus.json")).expect("corpus.json")
});
static GOLDENS: LazyLock<HashMap<String, Value>> = LazyLock::new(|| {
	serde_json::from_str(include_str!("testdata/goldens.json")).expect("goldens.json")
});

fn fixture_dns() -> FixtureDns {
	FixtureDns(
		serde_json::from_str::<Fixtures>(include_str!("testdata/dns.json")).expect("dns.json"),
	)
}

/// The fields `capture.ts` recorded from `parseMime`.
fn parsed_json(email: &ParsedEmail) -> Value {
	json!({
		"from": { "address": email.from.address, "name": email.from.name, "domain": email.from.domain },
		"to": { "address": email.to.address, "name": email.to.name },
		"subject": email.subject,
		"messageId": email.message_id,
		"text": email.text,
		"html": email.html,
		"headers": email.headers.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
		"receivedHeaders": email.received_headers,
		"connectingIp": email.connecting_ip,
		"heloDomain": email.helo_domain,
		"returnPath": email.return_path,
		"dkimSignatures": email.dkim_signatures,
		"rspamdScore": email.rspamd_score,
		"rspamdAction": email.rspamd_action,
		"rspamdSymbols": email.rspamd_symbols,
		"attachments": email.attachments.iter().map(|a| json!({ "contentType": a.content_type, "size": a.size })).collect::<Vec<_>>(),
	})
}

/// The first difference between two JSON values, as a JSON pointer.
fn first_difference(path: &str, expected: &Value, actual: &Value) -> Option<String> {
	match (expected, actual) {
		(Value::Object(e), Value::Object(a)) => {
			let ek: Vec<_> = e.keys().collect();
			let ak: Vec<_> = a.keys().collect();
			if ek != ak {
				return Some(format!("{path}: keys {ek:?} != {ak:?}"));
			}
			e.iter()
				.find_map(|(k, v)| first_difference(&format!("{path}/{k}"), v, &a[k]))
		}
		(Value::Array(e), Value::Array(a)) => {
			if let Some(d) = e
				.iter()
				.zip(a)
				.enumerate()
				.find_map(|(i, (x, y))| first_difference(&format!("{path}/{i}"), x, y))
			{
				return Some(d);
			}
			(e.len() != a.len()).then(|| format!("{path}: length {} != {}", e.len(), a.len()))
		}
		(Value::Number(e), Value::Number(a)) if e.as_f64() == a.as_f64() => None,
		_ if expected == actual => None,
		_ => Some(format!(
			"{path}: expected {} got {}",
			truncate(&expected.to_string()),
			truncate(&actual.to_string())
		)),
	}
}

fn truncate(s: &str) -> String {
	if s.len() > 400 {
		format!(
			"{}…",
			&s[..s.char_indices().nth(400).map_or(s.len(), |(i, _)| i)]
		)
	} else {
		s.to_string()
	}
}

/// Known, documented differences: (case, JSON pointers not compared).
/// - `too_many_parts`: mailparser stopped a few parts before the 1,000-node
///   cap (its stream lagged the splitter when the error hit).
/// - `linkify_fuzzy`: linkify-it also turned bare domains, e-mail addresses
///   and `@handles` into links when text and HTML parts are mixed siblings;
///   the port links `http(s)://` URLs only (see `mime::find_links`).
const KNOWN_DIFFERENCES: &[(&str, &[&str])] = &[
	(
		"too_many_parts",
		&[
			"/parsed/text",
			"/report/preview",
			"/report/categories/content",
		],
	),
	(
		"linkify_fuzzy",
		&[
			"/parsed/html",
			"/links",
			"/report/preview/htmlSnippet",
			"/report/categories/links",
			"/report/score",
			"/report/grade",
			"/report/verdict",
			"/report/verdictLabel",
			"/report/summary",
		],
	),
];

fn ignore(name: &str, root: &mut Value) {
	for (case, pointers) in KNOWN_DIFFERENCES {
		if *case != name {
			continue;
		}
		for pointer in *pointers {
			if let Some(slot) = root.pointer_mut(pointer) {
				*slot = Value::Null;
			}
		}
	}
}

fn fixed_blacklists() -> CategoryResult {
	CategoryResult {
		id: "blacklists".into(),
		title: "Blacklists / DNSBL".into(),
		mark: -0.5,
		status: CheckStatus::Pass,
		items: Vec::new(),
	}
}

#[tokio::test]
async fn golden_corpus_matches_the_ts_parser_and_analyzers() {
	let dns = fixture_dns();
	let mut failures = Vec::new();
	let mut compared = 0;
	let mut names: Vec<&String> = CORPUS.keys().collect();
	names.sort();
	for name in names {
		let raw = &CORPUS[name];
		let golden = &GOLDENS[name];
		if let Some(error) = golden.get("error") {
			let actual = parse_mime(raw).err().map(|e| e.0.to_string());
			if actual.as_deref() != error.as_str() {
				failures.push(format!("{name}: expected error {error}, got {actual:?}"));
			}
			continue;
		}
		let email = match parse_mime(raw) {
			Ok(email) => email,
			Err(error) => {
				failures.push(format!("{name}: unexpected error {}", error.0));
				continue;
			}
		};
		let mut actual_root = json!({ "parsed": parsed_json(&email) });
		let mut expected_root = json!({ "parsed": golden["parsed"].clone() });
		ignore(name, &mut actual_root);
		ignore(name, &mut expected_root);
		if let Some(d) =
			first_difference("parsed", &expected_root["parsed"], &actual_root["parsed"])
		{
			failures.push(format!("{name}: {d}"));
			continue;
		}

		let spf = analyzer::spf::check_spf(&email, &dns).await;
		let dkim = analyzer::dkim::check_dkim(&email, &dns).await;
		let dmarc = analyzer::dmarc::check_dmarc(&email, &spf, &dkim, &dns).await;
		let verdicts = json!({
			"spf": { "result": spf.result.as_str(), "spfDomain": spf.spf_domain, "spfRecord": spf.spf_record },
			"dkim": { "result": dkim.result.as_str(), "domain": dkim.domain, "aligned": dkim.aligned },
			"dmarc": { "result": dmarc.result.as_str(), "policy": dmarc.policy },
		});
		let expected_verdicts =
			json!({ "spf": golden["spf"], "dkim": golden["dkim"], "dmarc": golden["dmarc"] });
		if let Some(d) = first_difference("verdicts", &expected_verdicts, &verdicts) {
			failures.push(format!("{name}: {d}"));
			continue;
		}
		let signature = analyzer::signature(&email, &dns).await;
		let link_list = links::extract_links(&email);
		let prober = StubProber::new();
		let links_check = links::check_links(&link_list, &prober).await;
		let mut actual_root = json!({ "links": {
			"totalLinks": links_check.total_links,
			"brokenLinks": links_check.broken_links,
			"shorteners": links_check.shorteners,
			"insecureLinks": links_check.insecure_links,
		}});
		let mut expected_root = json!({ "links": golden["links"].clone() });
		ignore(name, &mut actual_root);
		ignore(name, &mut expected_root);
		if let Some(d) = first_difference("links", &expected_root["links"], &actual_root["links"]) {
			failures.push(format!("{name}: {d}"));
			continue;
		}
		let mut report = compute_score(
			&email,
			Categorized {
				signature,
				blacklists: fixed_blacklists(),
				content: content::check_content(&email),
				body: body::check_body(&email),
				links: links_check.category,
			},
		);
		report.received_at = String::new();
		let mut actual =
			json!({ "report": serde_json::to_value(&report).expect("report serializes") });
		let mut expected = json!({ "report": golden["report"].clone() });
		ignore(name, &mut actual);
		ignore(name, &mut expected);
		if let Some(d) = first_difference("report", &expected, &actual) {
			failures.push(format!("{name}: {d}"));
		}
		compared += 1;
	}
	assert_eq!(compared, CORPUS.len(), "{}", failures.join("\n"));
	assert!(
		failures.is_empty(),
		"{} mismatches:\n{}",
		failures.len(),
		failures.join("\n")
	);
}

// ------------------------------------------------- deliverability-test.test.ts

const SAMPLE: &str = "From: \"Reloop Notifications\" <support@reloop.sh>\nTo: \"Test User\" <test-a1b2c3@mail-test.reloop.email>\nSubject: Welcome to Reloop!\nMessage-ID: <test-12345@reloop.sh>\nReturn-Path: <bounces@reloop.sh>\nReceived: from mail.reloop.sh (mail.reloop.sh [198.51.100.25]) by inbound.reloop.sh; Mon, 25 Aug 2026 10:00:01 +0000\nDKIM-Signature: v=1; a=rsa-sha256; d=reloop.sh; s=reloop; bh=abc12345=; b=xyz9876=\nAuthentication-Results: mx.reloop.sh; dkim=pass (signature verified); spf=pass (reloop.sh: 198.51.100.25)\nX-Spam-Score: -1.2\nX-Spam-Status: No, score=-1.2 required=5 tests=R_SPF_ALLOW,R_DKIM_ALLOW,MIME_GOOD\nContent-Type: multipart/alternative; boundary=\"boundary-123\"\n\n--boundary-123\nContent-Type: text/plain; charset=\"utf-8\"\n\nWelcome to Reloop. We're excited to have you on board.\n\n--boundary-123\nContent-Type: text/html; charset=\"utf-8\"\n\n<html><body><h1>Welcome to Reloop</h1><p><a href=\"https://reloop.sh/dashboard\">Go to Dashboard</a></p><img src=\"https://reloop.sh/logo.png\" alt=\"Reloop Logo\" /></body></html>\n--boundary-123--";

#[test]
fn parses_mime_structure_and_headers() {
	let email = parse_mime(SAMPLE).unwrap();
	assert_eq!(email.from.address, "support@reloop.sh");
	assert_eq!(email.from.domain, "reloop.sh");
	assert_eq!(email.to.address, "test-a1b2c3@mail-test.reloop.email");
	assert_eq!(email.subject, "Welcome to Reloop!");
	assert_eq!(email.message_id.as_deref(), Some("<test-12345@reloop.sh>"));
	assert_eq!(email.return_path.as_deref(), Some("bounces@reloop.sh"));
	assert_eq!(email.connecting_ip.as_deref(), Some("198.51.100.25"));
	assert_eq!(email.dkim_signatures.len(), 1);
	assert_eq!(email.rspamd_score, Some(-1.2));
	assert!(email.rspamd_symbols.contains(&"R_DKIM_ALLOW".to_string()));
	assert!(email.text.contains("Welcome to Reloop"));
	assert!(email.html.contains("<h1>Welcome to Reloop</h1>"));
	let body = body::check_body(&email);
	assert_eq!(body.mark, 0.0);
	assert_eq!(body.status, CheckStatus::Pass);
	let content = content::check_content(&email);
	assert_eq!(content.mark, 0.0);
}

#[test]
fn penalizes_risky_html_and_missing_alt() {
	let email = parse_mime(
		"From: sender@example.com\nTo: recipient@example.com\nSubject: Notice\nContent-Type: text/html\n\n<html><body><script>alert(1)</script><img src=\"pic.jpg\"></body></html>",
	)
	.unwrap();
	let body = body::check_body(&email);
	assert_eq!(body.status, CheckStatus::Fail);
	assert!(body.mark < -1.0);
	assert!(body.items.iter().any(|i| i.id == "body-risky-html"));
	assert!(body.items.iter().any(|i| i.id == "body-img-alt"));
}

#[tokio::test]
async fn detects_shorteners_and_deceptive_anchors() {
	let email = parse_mime(
		"From: info@test.com\nTo: test@test.com\nSubject: Update Account\nContent-Type: text/html\n\n<html><body><a href=\"https://bit.ly/3xyz\">Short link</a><a href=\"https://evil-site.com/login\">https://paypal.com/security</a></body></html>",
	)
	.unwrap();
	let result = links::check_links(&links::extract_links(&email), &StubProber::new()).await;
	assert_eq!(result.category.status, CheckStatus::Fail);
	assert!(result.shorteners.contains(&"bit.ly".to_string()));
	assert!(
		result
			.category
			.items
			.iter()
			.any(|i| i.id == "links-deceptive")
	);
	assert!(
		result
			.category
			.items
			.iter()
			.any(|i| i.id == "links-shortener")
	);
}

#[test]
fn score_starts_at_ten() {
	let email = parse_mime(SAMPLE).unwrap();
	let category = |id: &str, mark: f64| CategoryResult {
		id: id.into(),
		title: id.into(),
		mark,
		status: CheckStatus::Pass,
		items: Vec::new(),
	};
	let report = compute_score(
		&email,
		Categorized {
			signature: category("signature", 0.0),
			blacklists: category("blacklists", 0.0),
			content: category("content", 0.0),
			body: category("body", 0.0),
			links: category("links", 0.0),
		},
	);
	assert_eq!(report.score, 10.0);
	assert_eq!(report.grade, "A+");
	let degraded = compute_score(
		&email,
		Categorized {
			signature: category("signature", -2.5),
			blacklists: category("blacklists", -2.0),
			content: category("content", 0.0),
			body: category("body", 0.0),
			links: category("links", 0.0),
		},
	);
	assert_eq!(degraded.score, 5.5);
	assert_eq!(degraded.grade, "C");
	let value = serde_json::to_value(&degraded).unwrap();
	assert_eq!(value["score"], json!(5.5));
	assert_eq!(value["verdict"], "needs_review");
	assert_eq!(
		serde_json::to_string(&value["categories"]["body"]["mark"]).unwrap(),
		"0"
	);
}

// ----------------------------------------------------------------- sessions --

fn network<'a>(
	dns: &'a FixtureDns,
	dnsbl: &'a FakeDnsbl,
	prober: &'a StubProber,
) -> Network<'a, FixtureDns, FakeDnsbl, StubProber> {
	Network {
		dns,
		dnsbl,
		dqs_key: None,
		prober,
	}
}

async fn new_session(store: &MemoryStore, address: &str) -> (String, Session) {
	let raw = super::session::generate_token();
	let session = Session {
		token: format!("test-{raw}"),
		address: address.replace("{token}", &format!("test-{raw}")),
		status: SessionStatus::Pending,
		created_at: "2026-12-11T00:00:00.000Z".into(),
		expires_at: "2026-12-12T00:00:00.000Z".into(),
		report: None,
		error: None,
	};
	store_session(store, &raw, &session).await;
	(raw, session)
}

#[tokio::test]
async fn session_lifecycle_create_inject_poll() {
	let store = MemoryStore::default();
	let (dns, dnsbl, prober) = (fixture_dns(), FakeDnsbl::default(), StubProber::new());
	let (raw, session) = new_session(&store, "{token}@mail-test.reloop.email").await;
	assert!(session.token.starts_with("test-") && raw.len() == 32);

	let pending = poll_session(&store, &session.token).await;
	assert_eq!(pending.status, SessionStatus::Pending);
	assert!(pending.report.is_none());

	let mime = SAMPLE.replace("test-a1b2c3@mail-test.reloop.email", &session.address);
	let result = process_inbound(&store, network(&dns, &dnsbl, &prober), mime).await;
	assert!(result.success, "{:?}", result.error);
	assert_eq!(result.token.as_deref(), Some(session.token.as_str()));

	let done = poll_session(&store, &session.token).await;
	assert_eq!(done.status, SessionStatus::Received);
	let report = done.report.expect("report");
	assert!(report["score"].as_f64().unwrap() > 0.0);
	// Both keys carry the same record.
	let by_prefixed = poll_session(&store, &format!("pluto+{}@x.example", session.token)).await;
	assert_eq!(by_prefixed.status, SessionStatus::Received);
	// The raw 128-bit token never reaches a header other than recipients.
	assert!(!report.to_string().contains("x-original-to"));
}

#[tokio::test]
async fn plus_addressed_and_rewritten_recipients_resolve() {
	let store = MemoryStore::default();
	let (dns, dnsbl, prober) = (fixture_dns(), FakeDnsbl::default(), StubProber::new());
	let (_, session) = new_session(&store, "pluto+{token}@mail-test.reloop.email").await;
	let mime = format!(
		"From: send@support.reloop.sh\nTo: pluto@mail-test.reloop.email\nX-Original-To: {0}\nReceived: from smtp.reloop.sh by inbound.reloop.sh for <{0}>; Wed, 26 Aug 2026 02:05:00 +0000\nSubject: Email six\nMessage-ID: <email-six-rewritten@support.reloop.sh>\nContent-Type: text/plain\n\nEmail six",
		session.address
	);
	let result = process_inbound(&store, network(&dns, &dnsbl, &prober), mime).await;
	assert!(result.success);
	assert_eq!(result.token.as_deref(), Some(session.token.as_str()));
}

#[test]
fn at_most_three_candidates_from_recipient_headers_only() {
	let guesses: Vec<String> = (0..5000)
		.map(|i| format!("x+test-{i:032x}@t.example"))
		.collect();
	let mime = format!(
		"To: {}\nSubject: test-{}\n\nbody",
		guesses.join(", "),
		"a".repeat(32)
	);
	let candidates = token_candidates(&mime);
	assert_eq!(candidates.len(), 3);
	assert!(!candidates.contains(&"a".repeat(32)));
	assert!(token_candidates("To: pluto+test-a1b2c3d4@x.example\n\n").is_empty());
	// 33 hex characters is not a token.
	assert!(token_candidates(&format!("To: test-{}@x\n\n", "b".repeat(33))).is_empty());
	// Upper case is read as lower case.
	assert_eq!(
		token_candidates(&format!("To: TEST-{}@x\n\n", "AB".repeat(16))),
		vec!["ab".repeat(16)]
	);
}

#[test]
fn tokens_compare_exactly() {
	assert!(tokens_match("test-abc", "test-abc"));
	assert!(!tokens_match("test-abc", "test-abd"));
	assert!(!tokens_match("test-ab", "test-abc"));
	assert_eq!(normalize_token(" TEST-ABCDEF12 "), "abcdef12");
	assert_eq!(normalize_token("pluto+test-abcdef12@x.example"), "abcdef12");
	assert_eq!(normalize_token("test_abcdef12"), "abcdef12");
	assert_eq!(super::session::generate_token().len(), 32);
	assert_ne!(
		super::session::generate_token(),
		super::session::generate_token()
	);
}

#[tokio::test]
async fn a_message_cannot_complete_another_session() {
	let store = MemoryStore::default();
	let (dns, dnsbl, prober) = (fixture_dns(), FakeDnsbl::default(), StubProber::new());
	new_session(&store, "{token}@mail-test.reloop.email").await;
	let result = process_inbound(
		&store,
		network(&dns, &dnsbl, &prober),
		format!(
			"To: test-{}@mail-test.reloop.email\nSubject: x\n\nhello",
			"0".repeat(32)
		),
	)
	.await;
	assert!(!result.success);
	let error = result.error.unwrap();
	assert_eq!(error, "No active test session for this message");
	assert!(!error.contains('@'));
}

#[tokio::test]
async fn legacy_sessions_poll_but_never_complete() {
	let store = MemoryStore::default();
	let (dns, dnsbl, prober) = (fixture_dns(), FakeDnsbl::default(), StubProber::new());
	let legacy = Session {
		token: "test-a1b2c3d4".into(),
		address: "test-a1b2c3d4@mail-test.reloop.email".into(),
		status: SessionStatus::Pending,
		created_at: "x".into(),
		expires_at: "y".into(),
		report: None,
		error: None,
	};
	store_session(&store, "a1b2c3d4", &legacy).await;
	assert_eq!(
		poll_session(&store, "test-a1b2c3d4").await.status,
		SessionStatus::Pending
	);
	let result = process_inbound(
		&store,
		network(&dns, &dnsbl, &prober),
		"To: test-a1b2c3d4@mail-test.reloop.email\n\nhi".into(),
	)
	.await;
	assert!(!result.success);
	let expired = poll_session(&store, "test-zzzz").await;
	assert_eq!(expired.status, SessionStatus::Expired);
	assert_eq!(expired.token, "test-zzzz");
	assert_eq!(poll_session(&store, &"x".repeat(200)).await.token.len(), 80);
}

#[tokio::test]
async fn analysis_errors_are_stored_on_the_session() {
	let store = MemoryStore::default();
	let (dns, dnsbl, prober) = (fixture_dns(), FakeDnsbl::default(), StubProber::new());
	let (_, session) = new_session(&store, "{token}@mail-test.reloop.email").await;
	let deep = format!("{}x{}", "<b>".repeat(10_050), "</b>".repeat(10_050));
	let mime = format!("To: {}\nContent-Type: text/html\n\n{deep}", session.address);
	let result = process_inbound(&store, network(&dns, &dnsbl, &prober), mime).await;
	assert!(!result.success);
	assert_eq!(result.error.as_deref(), Some("Failed to parse HTML"));
	let polled = poll_session(&store, &session.token).await;
	assert_eq!(polled.status, SessionStatus::Error);
	assert_eq!(polled.error.as_deref(), Some("Failed to parse HTML"));
}

// ------------------------------------------------------------------ probes --

#[tokio::test]
async fn probes_refuse_private_hosts_other_ports_and_http() {
	let prober = StubProber::new();
	for url in [
		"https://169.254.169.254/latest/meta-data/",
		"https://10.0.0.5/",
		"https://127.0.0.1/api/workflow/jobs",
		"https://localhost/",
		"https://[fd00::1]/",
		"https://redis/",
		"https://api.svc.cluster.local/",
		"https://0x7f.1/",
	] {
		let result = probe_url(url, &prober).await;
		assert_eq!(result.error, Some("Blocked destination"), "{url}");
		assert!(!result.ok);
	}
	for url in [
		"http://93.184.216.34/",
		"http://example.com:6379/",
		"https://example.com:8443/",
		"https://example.com:22/",
		"https://user:pass@example.com/",
	] {
		let result = probe_url(url, &prober).await;
		assert!(result.skipped && result.status.is_none(), "{url}");
	}
	assert!(prober.calls.lock().unwrap().is_empty());
	let ok = probe_url("https://example.com:443/a", &prober).await;
	assert_eq!((ok.status, ok.ok), (Some(200), true));
	assert_eq!(
		probe_url("https://h1.example/", &prober).await.status,
		Some(302)
	);
	assert_eq!(
		probe_url("https://refused.example/", &prober).await.error,
		Some("Connection failed")
	);
}

#[tokio::test]
async fn the_pinned_client_blocks_private_addresses_without_connecting() {
	let client = reloop_webhook_delivery::http::PinnedClient::shared();
	let result = probe_url("https://10.0.0.5/", client).await;
	assert_eq!(result.error, Some("Blocked destination"));
}

#[tokio::test]
async fn link_extraction_stays_linear_on_hostile_html() {
	let email = |html: String| ParsedEmail {
		html,
		..ParsedEmail::default()
	};
	for html in [
		"<a ".repeat(150_000),
		"<a href=\"https://x.example/\">".repeat(20_000),
		format!("<a href=\"https://y.example/\">{}", "<".repeat(100_000)),
	] {
		let started = Instant::now();
		let found = links::extract_links(&email(html));
		assert!(started.elapsed().as_millis() < 1_000);
		assert!(found.len() <= 200);
	}
	let found = links::extract_links(&email(
		"<p><A class=\"btn\" HREF=\"https://evil.example/login\"><b>https://paypal.com/</b></A></p>".into(),
	));
	assert_eq!(found.len(), 1);
	let checked = links::check_links(&found, &StubProber::new()).await;
	assert!(
		checked
			.category
			.items
			.iter()
			.any(|i| i.id == "links-deceptive")
	);

	let html: String = (0..12)
		.map(|i| {
			format!(
				"<a href=\"{}://h{i}.example:{}/\">x</a>",
				if i % 2 == 1 { "http" } else { "https" },
				if i % 3 == 0 { 8080 } else { 443 }
			)
		})
		.collect();
	let prober = StubProber::new();
	links::check_links(&links::extract_links(&email(html)), &prober).await;
	let calls = prober.calls.lock().unwrap();
	assert!(calls.len() <= 5);
	assert!(
		calls
			.iter()
			.all(|u| u.starts_with("https://") && !u.contains(":8080"))
	);
}

// -------------------------------------------------------------- MIME bombs --

#[test]
fn mime_bombs_are_bounded() {
	// Deeply nested multiparts: parsed without recursion.
	let mut deep = "Content-Type: text/plain\n\nleaf".to_string();
	for i in (0..900).rev() {
		deep =
			format!("Content-Type: multipart/mixed; boundary=\"n{i}\"\n\n--n{i}\n{deep}\n--n{i}--");
	}
	let started = Instant::now();
	let email = parse_mime(&deep).unwrap();
	assert_eq!(email.text, "leaf");
	eprintln!("deep multipart: {:?}", started.elapsed());

	// More than 1,000 parts: splitting stops at the cap.
	let parts: String = (0..5_000)
		.map(|i| format!("--m\nContent-Type: text/plain\n\np{i}\n"))
		.collect();
	let email = parse_mime(&format!(
		"Content-Type: multipart/mixed; boundary=m\n\n{parts}--m--"
	))
	.unwrap();
	assert!(email.text.split('\n').count() <= 1_000);
	eprintln!("5000 parts: {:?}", started.elapsed());

	// A header block over 1 MB: nothing is read (as in TS).
	let big = format!(
		"From: a@b.example\n{}\n\nbody",
		"X-Pad: y\n".repeat(150_000)
	);
	let email = parse_mime(&big).unwrap();
	assert!(email.headers.is_empty() && email.text.is_empty());
	eprintln!("big header: {:?}", started.elapsed());

	// 10 MB of HTML stays linear.
	let html = "<div><p>Hello <b>world</b> <a href=\"https://x.example/\">link</a></p></div>\n"
		.repeat(120_000);
	let started = Instant::now();
	let email = parse_mime(&format!("Content-Type: text/html\n\n{html}")).unwrap();
	assert!(!email.text.is_empty());
	eprintln!("10 MB html: {:?}", started.elapsed());

	// 10 MB of plain text through every content check.
	let text = "Hello friend, here is the weekly report with a link https://x.example/a.\n"
		.repeat(140_000);
	let started = Instant::now();
	let prepared =
		super::analyzer::prepare(&format!("Subject: s\nContent-Type: text/plain\n\n{text}"))
			.unwrap();
	assert!(prepared.links.len() <= 200);
	eprintln!("10 MB text: {:?}", started.elapsed());

	// Mixed text + HTML siblings: text-to-HTML with a pathological URL.
	let closers = format!("https://x.example/{}", ")".repeat(200_000));
	let started = Instant::now();
	parse_mime(&format!(
		"Content-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\n\n{closers}\n--b\nContent-Type: text/html\n\n<p>x</p>\n--b--"
	))
	.unwrap();
	assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());

	// Deep HTML fails the way the TS failed.
	let deep_html = format!("{}x{}", "<div>".repeat(10_050), "</div>".repeat(10_050));
	assert!(html_to_text(&deep_html).is_err());
	let err = parse_mime(&format!("Content-Type: text/html\n\n{deep_html}")).unwrap_err();
	assert_eq!(err.0, "Failed to parse HTML");
}

// -------------------------------------------------------------------- HTTP --

static APP: LazyLock<Router> = LazyLock::new(|| {
	let mut config = Config::from_env();
	config.redis_url = "redis://127.0.0.1:1".into();
	config.internal_secret = Some("test-internal-secret".into());
	let state = AppState::new(Arc::new(config)).unwrap();
	app::build(
		state,
		RateLimit::from_env(Redis::open("redis://127.0.0.1:1").unwrap()),
	)
});

async fn send(request: Request<Body>) -> (StatusCode, Value) {
	let response = APP.clone().oneshot(request).await.unwrap();
	let status = response.status();
	let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
	(status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

fn post(path: &str) -> axum::http::request::Builder {
	Request::post(format!("/api/tools/v1/deliverability-test{path}"))
		.header(header::CONTENT_TYPE, "application/json")
}

#[tokio::test]
async fn http_contract() {
	// Create works with Redis down (limits fail open).
	let (status, body) = send(post("").body(Body::empty()).unwrap()).await;
	assert_eq!(status, 200);
	let token = body["token"].as_str().unwrap().to_string();
	assert!(token.starts_with("test-") && token.len() == 37);
	assert!(body["address"].as_str().unwrap().contains(&token));
	assert!(
		body["pollUrl"]
			.as_str()
			.unwrap()
			.ends_with(&format!("/api/tools/v1/deliverability-test/{token}"))
	);
	assert!(body["expiresAt"].as_str().unwrap().ends_with('Z'));

	// Polling an unknown token is a 200 with the expired body.
	let (status, body) = send(
		Request::get("/api/tools/v1/deliverability-test/test-0123456789abcdef0123456789abcdef")
			.header(header::USER_AGENT, "t")
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, 200);
	assert_eq!(body["status"], "expired");
	assert_eq!(body["address"], "");

	let long = "a".repeat(321);
	let (status, _) = send(
		Request::get(format!("/api/tools/v1/deliverability-test/{long}"))
			.header(header::USER_AGENT, "t")
			.body(Body::empty())
			.unwrap(),
	)
	.await;
	assert_eq!(status, 422);

	// Inject: body shape, size caps, unknown session.
	let inject = |body: String, secret: Option<&str>| {
		let mut builder = post("/inject");
		if let Some(secret) = secret {
			builder = builder.header("x-internal-secret", secret);
		}
		builder.body(Body::from(body)).unwrap()
	};
	assert_eq!(send(inject("{bad".into(), None)).await.0, 400);
	assert_eq!(send(inject("{}".into(), None)).await.0, 422);
	let (status, body) = send(inject(
		json!({"rawMime": "To: x@y.example\n\nhi"}).to_string(),
		None,
	))
	.await;
	assert_eq!(status, 200);
	assert_eq!(
		body,
		json!({"success": false, "error": "No active test session for this message"})
	);

	let big = "x".repeat(1024 * 1024 + 10);
	let (status, body) = send(inject(json!({"rawMime": big}).to_string(), None)).await;
	assert_eq!(status, 413);
	assert_eq!(body["message"], "Message too large");
	// Internal callers may send up to 10 MB.
	let (status, _) = send(inject(
		json!({"rawMime": big}).to_string(),
		Some("test-internal-secret"),
	))
	.await;
	assert_eq!(status, 200);
}

// -------------------------------------------------------------- blacklists --

#[tokio::test]
async fn blacklists_follow_the_ts_penalties() {
	use std::net::Ipv4Addr;

	use reloop_dns::Lookup;

	let email = parse_mime(
		"From: a@listed.example\nReturn-Path: <b@bounce.example>\nReceived: from x (x [93.184.216.34])\n\nhi",
	)
	.unwrap();
	let mut dnsbl = FakeDnsbl::default();
	dnsbl.a.insert(
		"34.216.184.93.zen.spamhaus.org".into(),
		Lookup::Answer(vec![Ipv4Addr::new(127, 0, 0, 2)]),
	);
	dnsbl.a.insert(
		"listed.example.dbl.spamhaus.org".into(),
		Lookup::Answer(vec![Ipv4Addr::new(127, 0, 1, 2)]),
	);
	let category = analyzer::blacklists::check_blacklists(&email, &dnsbl, None).await;
	assert_eq!(category.status, CheckStatus::Fail);
	let ids: Vec<&str> = category.items.iter().map(|i| i.id.as_str()).collect();
	assert!(ids.contains(&"dnsbl-spamhaus-zen"), "{ids:?}");
	let zen = category
		.items
		.iter()
		.find(|i| i.id == "dnsbl-spamhaus-zen")
		.unwrap();
	assert_eq!(zen.mark, -2.5);
	assert_eq!(zen.title, "Spamhaus ZEN (93.184.216.34)");
	assert!(category.mark <= -4.5);
	// Both domains were asked; nothing was sent for a private IP.
	let asked = dnsbl.asked.lock().unwrap().clone();
	assert!(asked.iter().any(|n| n.starts_with("bounce.example.")));

	let local = parse_mime("From: a@clean.example\nReceived: from x (x [10.0.0.1])\n\nhi").unwrap();
	let quiet = FakeDnsbl::default();
	let category = analyzer::blacklists::check_blacklists(&local, &quiet, None).await;
	assert_eq!(category.status, CheckStatus::Pass);
	let ids: Vec<&str> = category.items.iter().map(|i| i.id.as_str()).collect();
	assert_eq!(ids, ["dnsbl-domain-clean", "dnsbl-skipped"]);
	assert!(
		quiet
			.asked
			.lock()
			.unwrap()
			.iter()
			.all(|n| !n.contains("1.0.0.10"))
	);
}

#[test]
fn dedupe_keys_use_the_message_id() {
	use super::session::dedupe_key;
	assert_eq!(
		dedupe_key("Subject: x\nmessage-ID:   <a@b>\n\nbody"),
		"<a@b>"
	);
	assert_eq!(
		dedupe_key("Message-ID: none\nX: <c@d>"),
		"Message-ID: none\nX: <c@d>"
	);
	assert_eq!(dedupe_key(&"y".repeat(400)).len(), 300);
}
