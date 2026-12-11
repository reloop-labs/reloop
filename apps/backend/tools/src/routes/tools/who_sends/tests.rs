//! `who-sends.test.ts`, plus golden comparisons against TS outputs and the
//! nested-SPF bounds.

use super::{
	controller,
	service::{
		IdentifySendersInput, InboxInfo, MAX_NESTED_LOOKUPS, NestedInclude, SenderDkim, SenderSpf,
		WhoSendsVerdict, identify_senders, map_dkim_selector_to_vendor, map_spf_include_to_vendor,
		resolve_nested_spf_includes,
	},
};
use crate::routes::tools::auth_checker::dns::fixture::{
	assert_golden, fixtures, goldens, input_str,
};

fn vendor(host: &str) -> Option<&'static str> {
	map_spf_include_to_vendor(host).map(|v| v.name)
}

#[test]
fn maps_known_spf_vendors() {
	assert_eq!(vendor("_spf.google.com"), Some("Google Workspace"));
	assert_eq!(vendor("spf.protection.outlook.com"), Some("Microsoft 365"));
	assert_eq!(vendor("amazonses.com"), Some("Amazon SES"));
	assert_eq!(vendor("sendgrid.net"), Some("SendGrid"));
	assert_eq!(vendor("servers.mcsv.net"), Some("Mailchimp"));
	assert_eq!(vendor("reloop.sh"), Some("Reloop"));
	assert_eq!(vendor("spf.custom-unlisted.io"), None);
	assert_eq!(vendor(" MX.ZOHO.EU "), Some("Zoho Mail"));
}

#[test]
fn maps_dkim_selectors_and_ambiguous_s1() {
	let name =
		|sel: &str, present: &[&str]| map_dkim_selector_to_vendor(sel, present).0.map(|v| v.name);
	assert_eq!(name("google", &[]), Some("Google Workspace"));
	assert_eq!(name("k1", &[]), Some("Mailchimp"));
	assert_eq!(name("ses", &[]), Some("Amazon SES"));
	assert_eq!(name("s1", &["SendGrid"]), Some("SendGrid"));
	assert_eq!(name("s1", &["Reloop"]), Some("Reloop"));
	assert_eq!(name("s1", &[]), None);
	assert!(map_dkim_selector_to_vendor("s1", &[]).1);
}

fn spf(qualifier: &str, includes: &[&str], ip4: &[&str]) -> SenderSpf {
	SenderSpf {
		published: true,
		qualifier: Some(qualifier.into()),
		lookup_count: includes.len() as u32,
		includes: includes.iter().map(|s| s.to_string()).collect(),
		ip4: ip4.iter().map(|s| s.to_string()).collect(),
		ip6: vec![],
		raw_record: Some("v=spf1 ...".into()),
	}
}

fn inbox(provider: Option<&str>, exchanges: &[&str]) -> Option<InboxInfo> {
	Some(InboxInfo {
		provider: provider.map(str::to_string),
		exchanges: exchanges.iter().map(|s| s.to_string()).collect(),
	})
}

fn dkim(selector: Option<&str>) -> SenderDkim {
	SenderDkim {
		published: selector.is_some(),
		selector: selector.map(str::to_string),
		key_length: selector.map(|_| 2048),
	}
}

fn google() -> Option<InboxInfo> {
	inbox(Some("Google Workspace"), &["aspmx.l.google.com"])
}

#[test]
fn case_1_split_stack() {
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: google(),
		spf: spf("~all", &["_spf.google.com", "amazonses.com"], &[]),
		dkim: dkim(None),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::SplitStack);
	assert!(report.headline.contains("Google Workspace inbox"));
	assert!(report.headline.contains("Amazon SES"));
	assert_eq!(report.inbox.provider.as_deref(), Some("Google Workspace"));
	assert!(report.senders.iter().any(|s| s.vendor == "Amazon SES"));
}

#[test]
fn case_2_and_3_single_stack() {
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: google(),
		spf: spf("~all", &["_spf.google.com"], &[]),
		dkim: dkim(Some("google")),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::SingleStack);
	assert!(
		report
			.headline
			.contains("Google Workspace receives and sends this company’s mail")
	);
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: inbox(
			Some("Microsoft 365"),
			&["acme-com.mail.protection.outlook.com"],
		),
		spf: spf("-all", &["spf.protection.outlook.com"], &[]),
		dkim: dkim(Some("selector1")),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::SingleStack);
	assert!(
		report
			.headline
			.contains("Microsoft 365 receives and sends this company’s mail")
	);
}

#[test]
fn case_4_crowded() {
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: google(),
		spf: spf(
			"~all",
			&[
				"_spf.google.com",
				"amazonses.com",
				"sendgrid.net",
				"servers.mcsv.net",
				"zendesk.com",
				"hubspotemail.net",
			],
			&[],
		),
		dkim: dkim(Some("google")),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::Crowded);
	assert!(report.headline.contains("6 services can send as acme.com"));
	assert!(
		report
			.senders
			.iter()
			.find(|s| s.vendor == "Mailchimp")
			.unwrap()
			.leftover
	);
}

#[test]
fn case_5_nested_includes() {
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: google(),
		spf: spf("~all", &["spf.acme.com"], &[]),
		dkim: dkim(None),
		nested_spf: vec![NestedInclude {
			original_host: "spf.acme.com".into(),
			nested_host: "sendgrid.net".into(),
		}],
		..Default::default()
	});
	let sendgrid = report
		.senders
		.iter()
		.find(|s| s.vendor == "SendGrid")
		.unwrap();
	assert!(
		sendgrid.evidence[0]
			.value
			.contains("spf.acme.com → sendgrid.net")
	);
	assert!(report.unnamed.includes.is_empty());
}

#[test]
fn case_6_opaque() {
	let report = identify_senders(IdentifySendersInput {
		domain: "acme.com".into(),
		inbox: inbox(None, &[]),
		spf: spf("-all", &[], &["203.0.113.10", "203.0.113.11"]),
		dkim: dkim(None),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::Opaque);
	assert!(
		report
			.headline
			.contains("Sending IPs are listed, but we can’t name the vendor")
	);
	assert_eq!(report.unnamed.ip4.len(), 2);
}

#[test]
fn case_8_and_9_unpublished_and_wide_open() {
	let report = identify_senders(IdentifySendersInput {
		domain: "newdomain.com".into(),
		inbox: google(),
		spf: SenderSpf::default(),
		dkim: dkim(None),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::Unpublished);
	assert!(report.headline.contains("No sending policy"));
	let report = identify_senders(IdentifySendersInput {
		domain: "open.com".into(),
		inbox: google(),
		spf: spf("+all", &["_spf.google.com"], &[]),
		dkim: dkim(None),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::WideOpen);
	assert!(
		report
			.headline
			.contains("Anyone on the internet is authorized to send")
	);
}

#[test]
fn case_15_send_only() {
	let report = identify_senders(IdentifySendersInput {
		domain: "mail.acme.com".into(),
		inbox: inbox(None, &[]),
		spf: spf("~all", &["amazonses.com"], &[]),
		dkim: dkim(Some("ses")),
		..Default::default()
	});
	assert_eq!(report.verdict, WhoSendsVerdict::SendOnly);
	assert!(
		report
			.headline
			.contains("Mail is sent via Amazon SES. This domain does not receive mail.")
	);
}

#[tokio::test]
async fn matches_ts_goldens() {
	for golden in goldens("who-sends") {
		let dns = fixtures();
		let result = controller(&dns, input_str(&golden, "domain").unwrap_or_default()).await;
		assert_golden(result, &golden, |_| {});
	}
}

/// At most 10 nested hosts, each asked once, TXT only, one level deep:
/// an include that points back at itself cannot loop.
#[tokio::test]
async fn nested_spf_is_bounded_and_flat() {
	let dns = fixtures();
	let mut hosts: Vec<String> = (0..30).map(|i| format!("h{i}.loop.example")).collect();
	hosts.insert(0, "spf.nested.example".into());
	hosts.insert(1, "spf.nested.example".into());
	let nested = resolve_nested_spf_includes(&dns, &hosts).await;
	let queried = dns.queried();
	assert_eq!(queried.len(), MAX_NESTED_LOOKUPS - 1, "{queried:?}");
	assert!(queried.iter().all(|q| q.starts_with("TXT ")));
	// Both copies of the duplicate host report their children, as in TS.
	assert_eq!(
		nested
			.iter()
			.filter(|n| n.nested_host == "servers.mcsv.net")
			.count(),
		2
	);
	assert!(nested.iter().any(|n| n.nested_host == "_spf.mailgun.org"));

	let mut looping = fixtures();
	looping.txt.insert(
		"self.example".into(),
		super::super::auth_checker::dns::fixture::Answer::Records(vec![vec![
			"v=spf1 include:self.example redirect=self.example".into(),
		]]),
	);
	let nested = resolve_nested_spf_includes(&looping, &["self.example".to_string()]).await;
	assert_eq!(nested.len(), 2);
	assert_eq!(looping.queried().len(), 1);
}
