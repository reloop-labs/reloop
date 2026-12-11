//! `spoof-checker.test.ts`, plus golden comparisons against TS outputs.

use super::{
	controller,
	service::{
		DmarcFacts, InboxOutcome, SpoofDkim, SpoofInput, SpoofMx, SpoofVerdict,
		evaluate_spoofability,
	},
};
use crate::routes::tools::auth_checker::{
	AuthSpfResult, CheckStatus,
	dns::fixture::{assert_golden, fixtures, goldens, input_str},
};

fn spf() -> AuthSpfResult {
	AuthSpfResult {
		status: CheckStatus::Pass,
		published: true,
		raw_record: Some("v=spf1 include:_spf.google.com ~all".into()),
		qualifier: Some("~all".into()),
		lookup_count: 1,
		mechanisms: vec!["include:_spf.google.com".into(), "~all".into()],
		includes: vec!["_spf.google.com".into()],
		ip4: vec![],
		ip6: vec![],
		warnings: vec![],
	}
}

fn dmarc(policy: Option<&str>, pct: Option<i64>) -> DmarcFacts {
	DmarcFacts {
		published: policy.is_some(),
		policy: policy.map(str::to_string),
		subdomain_policy: None,
		percentage: pct,
		raw_record: policy.map(|p| format!("v=DMARC1; p={p}")),
		warnings: vec![],
	}
}

fn input(spf: AuthSpfResult, dmarc: DmarcFacts) -> SpoofInput {
	SpoofInput {
		spf,
		dmarc,
		dkim: SpoofDkim {
			published: true,
			selector: Some("s1".into()),
			key_length: Some(2048),
		},
		mx: SpoofMx {
			published: true,
			provider: Some("Google Workspace".into()),
		},
		response_time_ms: None,
		resolved_at: None,
	}
}

#[test]
fn case_1_no_dmarc_is_spoofable() {
	let res = evaluate_spoofability("newstartup.io", input(spf(), dmarc(None, None)));
	assert_eq!(res.verdict, SpoofVerdict::Spoofable);
	assert!(res.spoofable);
	assert_eq!(res.inbox_outcome, InboxOutcome::Delivered);
	assert!(
		res.headline
			.contains("Yes — anyone can send as you@newstartup.io")
	);
	assert!(res.summary.contains("No DMARC record is published"));
}

#[test]
fn case_2_p_none_is_spoofable() {
	let res = evaluate_spoofability("acme.com", input(spf(), dmarc(Some("none"), Some(100))));
	assert_eq!(res.verdict, SpoofVerdict::Spoofable);
	assert_eq!(res.inbox_outcome, InboxOutcome::Delivered);
	assert!(
		res.headline
			.contains("Yes — anyone can send as you@acme.com")
	);
	assert!(res.summary.contains("p=none"));
}

#[test]
fn case_3_quarantine_is_partial() {
	let res = evaluate_spoofability(
		"acme.com",
		input(spf(), dmarc(Some("quarantine"), Some(100))),
	);
	assert_eq!(res.verdict, SpoofVerdict::PartiallyProtected);
	assert!(res.spoofable);
	assert_eq!(res.inbox_outcome, InboxOutcome::Spam);
	assert!(res.headline.contains("Sometimes"));
	assert_eq!(res.next_step.href, "/tools/auth-checker?domain=acme.com");
}

#[test]
fn case_4_reject_with_spf_is_protected() {
	let res = evaluate_spoofability("stripe.com", input(spf(), dmarc(Some("reject"), Some(100))));
	assert_eq!(res.verdict, SpoofVerdict::Protected);
	assert!(!res.spoofable);
	assert_eq!(res.inbox_outcome, InboxOutcome::Rejected);
	assert!(
		res.headline
			.contains("No, receivers are told to reject fakes as you@stripe.com")
	);
}

#[test]
fn case_5_partial_pct() {
	let res = evaluate_spoofability("acme.com", input(spf(), dmarc(Some("reject"), Some(50))));
	assert_eq!(res.verdict, SpoofVerdict::PartiallyProtected);
	assert_eq!(res.inbox_outcome, InboxOutcome::Spam);
	assert!(res.summary.contains("50%"));
}

#[test]
fn case_6_plus_all_beats_reject() {
	let mut open = spf();
	open.qualifier = Some("+all".into());
	open.raw_record = Some("v=spf1 +all".into());
	let res = evaluate_spoofability("badspf.com", input(open, dmarc(Some("reject"), Some(100))));
	assert_eq!(res.verdict, SpoofVerdict::Spoofable);
	assert_eq!(res.inbox_outcome, InboxOutcome::Delivered);
	assert!(
		res.headline
			.contains("Yes — anyone can send as you@badspf.com")
	);
	assert!(res.summary.contains("+all"));
}

#[test]
fn case_8_reject_without_spf() {
	let missing = AuthSpfResult {
		status: CheckStatus::Fail,
		published: false,
		raw_record: None,
		qualifier: None,
		lookup_count: 0,
		mechanisms: vec![],
		includes: vec![],
		ip4: vec![],
		ip6: vec![],
		warnings: vec![],
	};
	let res = evaluate_spoofability(
		"nospf.com",
		input(missing, dmarc(Some("reject"), Some(100))),
	);
	assert_eq!(res.verdict, SpoofVerdict::PartiallyProtected);
	assert!(res.summary.contains("no SPF record was found"));
}

#[test]
fn case_9_subdomain_hole() {
	let mut facts = dmarc(Some("reject"), Some(100));
	facts.subdomain_policy = Some("none".into());
	let res = evaluate_spoofability("acme.com", input(spf(), facts));
	assert_eq!(res.verdict, SpoofVerdict::Protected);
	assert!(
		res.subdomain_note
			.as_deref()
			.unwrap()
			.contains("subdomains have 'sp=none'")
	);
	assert!(res.reasons.iter().any(|r| r.id == "subdomain-hole"));
}

#[test]
fn case_16_multiple_dmarc() {
	let mut facts = dmarc(Some("reject"), Some(100));
	facts.warnings = vec!["Multiple DMARC records found.".into()];
	let res = evaluate_spoofability("twodmarc.com", input(spf(), facts));
	assert_eq!(res.verdict, SpoofVerdict::Spoofable);
	assert!(res.summary.contains("Multiple DMARC records"));
}

#[tokio::test]
async fn matches_ts_goldens() {
	for golden in goldens("spoof-checker") {
		let dns = fixtures();
		let result = controller(&dns, input_str(&golden, "domain").unwrap_or_default()).await;
		assert_golden(result, &golden, |_| {});
	}
}
