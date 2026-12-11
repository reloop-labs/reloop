//! `who-sends.service.ts`: which email providers a domain's DNS authorizes
//! to send for it (SPF includes, one level of nested includes, the DKIM
//! selector) and who receives its mail (MX).

use std::{collections::HashMap, time::Instant};

use reloop_dns::Lookup;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::routes::tools::auth_checker::{
	AuthDns, check_domain_auth, clean_domain_input,
	js::{self, join_all},
	parse_spf_record,
};

/// Nested SPF lookups per request (`maxTotalLookups`), each 1.2 s.
pub const MAX_NESTED_LOOKUPS: usize = 10;
pub const NESTED_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1200);

/// One known sending vendor (`VENDOR_CATALOG`). `spf_suffixes` are the
/// `/<suffix>$/i` patterns.
#[derive(Debug)]
pub struct Vendor {
	pub id: &'static str,
	pub name: &'static str,
	pub spf_suffixes: &'static [&'static str],
	pub dkim_selectors: &'static [&'static str],
	pub ambiguous_selectors: &'static [&'static str],
}

const fn vendor(
	id: &'static str,
	name: &'static str,
	spf_suffixes: &'static [&'static str],
	dkim_selectors: &'static [&'static str],
) -> Vendor {
	Vendor {
		id,
		name,
		spf_suffixes,
		dkim_selectors,
		ambiguous_selectors: &[],
	}
}

pub static VENDOR_CATALOG: &[Vendor] = &[
	Vendor {
		ambiguous_selectors: &["s1"],
		..vendor(
			"reloop",
			"Reloop",
			&["reloop.sh", "reloop.email", "spf.reloop.sh"],
			&["reloop"],
		)
	},
	vendor(
		"google_workspace",
		"Google Workspace",
		&["_spf.google.com", "_spf.googlemail.com", "google.com"],
		&["google"],
	),
	vendor(
		"microsoft_365",
		"Microsoft 365",
		&[
			"spf.protection.outlook.com",
			"protection.outlook.com",
			"outlook.com",
		],
		&["selector1", "selector2"],
	),
	vendor(
		"amazon_ses",
		"Amazon SES",
		&["amazonses.com", "_spf.amazonses.com"],
		&["ses", "amazonses"],
	),
	Vendor {
		ambiguous_selectors: &["s1"],
		..vendor(
			"sendgrid",
			"SendGrid",
			&["sendgrid.net", "sendgrid.com"],
			&["sendgrid", "smtpapi", "s2"],
		)
	},
	vendor(
		"mailgun",
		"Mailgun",
		&["mailgun.org", "mailgun.com"],
		&["mailo", "mxa", "mailgun"],
	),
	vendor(
		"postmark",
		"Postmark",
		&["postmarkapp.com", "mtasv.net", "wildbit.com"],
		&["postmark", "pm"],
	),
	vendor(
		"mailchimp",
		"Mailchimp",
		&[
			"servers.mcsv.net",
			"mcsv.net",
			"mandrillapp.com",
			"mandrill.com",
		],
		&["k1", "k2", "k3", "mandrill"],
	),
	vendor(
		"hubspot",
		"HubSpot",
		&["hubspotemail.net", "hubspot.com"],
		&["hs1", "hs2"],
	),
	vendor(
		"zendesk",
		"Zendesk",
		&["zendesk.com", "spf.zendesk.com", "mail.zendesk.com"],
		&["zendesk1", "zendesk2"],
	),
	vendor(
		"salesforce",
		"Salesforce / Marketing Cloud",
		&[
			"exacttarget.com",
			"salesforce.com",
			"cust-spf.exacttarget.com",
		],
		&["mta", "sfmc"],
	),
	vendor(
		"sparkpost",
		"SparkPost / MessageBird",
		&["sparkpostmail.com", "sparkpost.com"],
		&["scph", "sparkpost"],
	),
	vendor("customer_io", "Customer.io", &["customer.io"], &["cio"]),
	vendor("loops", "Loops", &["loops.so"], &["loops"]),
	vendor(
		"resend",
		"Resend",
		&["resend.com", "resend.app"],
		&["resend"],
	),
	vendor(
		"valimail",
		"Valimail",
		&["vali.email", "valimail.com", "valimail.net"],
		&["valimail", "vm"],
	),
	vendor(
		"cloudflare",
		"Cloudflare Email",
		&["_spf.mx.cloudflare.net", "cloudflare.com", "cloudflare.net"],
		&["cloudflare"],
	),
	vendor(
		"proofpoint",
		"Proofpoint",
		&["pphosted.com", "proofpoint.com"],
		&["proofpoint", "pp"],
	),
	vendor(
		"mimecast",
		"Mimecast",
		&["mimecast.com", "dmarcanalyzer.com"],
		&["mimecast"],
	),
	vendor(
		"barracuda",
		"Barracuda",
		&["barracudanetworks.com", "ess.barracudanetworks.com"],
		&["barracuda"],
	),
	vendor(
		"redsift",
		"Red Sift (OnDMARC)",
		&["ondmarc.com", "redsift.com"],
		&["ondmarc"],
	),
	vendor(
		"powerdmarc",
		"PowerDMARC",
		&["powerdmarc.com"],
		&["powerdmarc"],
	),
	vendor("easydmarc", "EasyDMARC", &["easydmarc.com"], &["easydmarc"]),
	vendor(
		"zoho",
		"Zoho Mail",
		&["zoho.com", "zoho.eu", "zoho.in", "transmail.net"],
		&["zmail", "zoho"],
	),
	vendor(
		"proton",
		"Proton Mail",
		&["protonmail.ch", "proton.me"],
		&["protonmail"],
	),
	vendor(
		"fastmail",
		"Fastmail",
		&["messagingengine.com", "fastmail.com"],
		&["mesmtp", "fm1"],
	),
	vendor(
		"icloud",
		"iCloud Mail",
		&["icloud.com", "apple.com"],
		&["icloud"],
	),
	vendor(
		"brevo",
		"Brevo (Sendinblue)",
		&["sendinblue.com", "brevo.com"],
		&["mail"],
	),
	vendor(
		"klaviyo",
		"Klaviyo",
		&["klaviyo.com", "klaviyomail.com"],
		&["kl"],
	),
];

/// `mapSpfIncludeToVendor`.
pub fn map_spf_include_to_vendor(host: &str) -> Option<&'static Vendor> {
	let clean = js::trim(&host.to_lowercase()).to_string();
	VENDOR_CATALOG
		.iter()
		.find(|vendor| vendor.spf_suffixes.iter().any(|s| clean.ends_with(s)))
}

/// `mapDkimSelectorToVendor`: `(vendor, is_ambiguous)`. An ambiguous
/// selector (`s1`) belongs to a vendor only when SPF already names it.
pub fn map_dkim_selector_to_vendor(
	selector: &str,
	present_spf_vendors: &[&str],
) -> (Option<&'static Vendor>, bool) {
	let sel = js::trim(&selector.to_lowercase()).to_string();
	if let Some(vendor) = VENDOR_CATALOG
		.iter()
		.find(|v| v.dkim_selectors.contains(&sel.as_str()))
	{
		return (Some(vendor), false);
	}
	let matches: Vec<&'static Vendor> = VENDOR_CATALOG
		.iter()
		.filter(|v| v.ambiguous_selectors.contains(&sel.as_str()))
		.collect();
	if matches.is_empty() {
		return (None, false);
	}
	match matches
		.iter()
		.find(|v| present_spf_vendors.contains(&v.name))
	{
		Some(vendor) => (Some(vendor), matches.len() > 1),
		None => (None, true),
	}
}

/// One nested include (`{originalHost, nestedHost}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedInclude {
	pub original_host: String,
	pub nested_host: String,
}

/// `resolveNestedSpfIncludes`: one level of `include:` / `redirect=` under
/// each of the first [`MAX_NESTED_LOOKUPS`] unmatched includes. TXT only,
/// through `dns` (public resolvers), never recursive, so an SPF loop or a
/// chain of includes cannot multiply queries; a host listed twice is asked
/// once. Failed or empty lookups are skipped, as in TS.
pub async fn resolve_nested_spf_includes<D: AuthDns>(
	dns: &D,
	unmatched_includes: &[String],
) -> Vec<NestedInclude> {
	let hosts = &unmatched_includes[..unmatched_includes.len().min(MAX_NESTED_LOOKUPS)];
	let mut unique: Vec<&str> = Vec::new();
	for host in hosts {
		if !unique.contains(&host.as_str()) {
			unique.push(host);
		}
	}
	let answers = join_all(
		unique
			.iter()
			.map(|host| async move { dns.txt(host, NESTED_TIMEOUT).await })
			.collect(),
	)
	.await;
	let children: HashMap<&str, Vec<String>> = unique
		.iter()
		.zip(answers)
		.map(|(host, lookup)| {
			let mut nested = Vec::new();
			if let Lookup::Answer(records) = lookup
				&& let Some(spf) = records
					.iter()
					.map(|chunks| js::trim(&chunks.concat()).to_string())
					.find(|txt| txt.starts_with("v=spf1"))
			{
				nested.extend(parse_spf_record(&spf).includes);
				if let Some(target) = js::match_after(&spf, "redirect=", js::is_js_whitespace) {
					nested.push(target.to_string());
				}
			}
			(*host, nested)
		})
		.collect();
	hosts
		.iter()
		.flat_map(|host| {
			children
				.get(host.as_str())
				.into_iter()
				.flatten()
				.map(|nested| NestedInclude {
					original_host: host.clone(),
					nested_host: nested.clone(),
				})
		})
		.collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceType {
	SpfInclude,
	NestedSpfInclude,
	DkimSelector,
	MxHost,
	Ip4,
	Ip6,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SenderEvidence {
	#[serde(rename = "type")]
	pub kind: EvidenceType,
	pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SenderRole {
	InboxAndSend,
	InboxOnly,
	Send,
	DkimOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
	High,
	Medium,
	Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SenderItem {
	pub vendor: String,
	pub role: SenderRole,
	pub confidence: Confidence,
	pub leftover: bool,
	pub evidence: Vec<SenderEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct InboxInfo {
	pub provider: Option<String>,
	pub exchanges: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UnnamedSenders {
	pub ip4: Vec<String>,
	pub ip6: Vec<String>,
	pub includes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoSendsSpf {
	pub published: bool,
	pub qualifier: Option<String>,
	pub lookup_count: u32,
	pub raw_record: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WhoSendsNextStep {
	pub title: String,
	pub body: String,
	pub href: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhoSendsVerdict {
	SingleStack,
	SplitStack,
	Crowded,
	SendOnly,
	Opaque,
	Unpublished,
	WideOpen,
}

/// The who-sends response body (`WhoSendsReport`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WhoSendsReport {
	pub domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub verdict: WhoSendsVerdict,
	pub headline: String,
	pub summary: String,
	pub disclaimer: String,
	pub inbox: InboxInfo,
	pub senders: Vec<SenderItem>,
	pub unnamed: UnnamedSenders,
	pub spf: WhoSendsSpf,
	pub next_step: WhoSendsNextStep,
	#[serde(default)]
	pub subdomain_note: Option<String>,
}

/// SPF facts [`identify_senders`] reads.
#[derive(Debug, Clone, Default)]
pub struct SenderSpf {
	pub published: bool,
	pub qualifier: Option<String>,
	pub lookup_count: u32,
	pub includes: Vec<String>,
	pub ip4: Vec<String>,
	pub ip6: Vec<String>,
	pub raw_record: Option<String>,
}

/// DKIM facts [`identify_senders`] reads.
#[derive(Debug, Clone, Default)]
pub struct SenderDkim {
	pub published: bool,
	pub selector: Option<String>,
	pub key_length: Option<u32>,
}

/// `IdentifySendersInput`.
#[derive(Debug, Clone, Default)]
pub struct IdentifySendersInput {
	pub domain: String,
	pub inbox: Option<InboxInfo>,
	pub spf: SenderSpf,
	pub dkim: SenderDkim,
	pub nested_spf: Vec<NestedInclude>,
	pub dmarc_subdomain_policy: Option<String>,
	pub dmarc_policy: Option<String>,
	pub response_time_ms: u64,
	pub resolved_at: Option<String>,
}

const DISCLAIMER: &str = "This is who DNS authorizes, not who sent mail last week. DNS is a permission list, not a volume log.";

/// Both directions of `a.includes(b)`, lowercased.
fn related(a: &str, b: &str) -> bool {
	let (a, b) = (a.to_lowercase(), b.to_lowercase());
	a.contains(&b) || b.contains(&a)
}

/// `identifySenders`: the pure decision tree.
pub fn identify_senders(input: IdentifySendersInput) -> WhoSendsReport {
	let IdentifySendersInput {
		domain,
		inbox,
		spf,
		dkim,
		nested_spf,
		dmarc_subdomain_policy,
		dmarc_policy,
		response_time_ms,
		resolved_at,
	} = input;
	let inbox = inbox.unwrap_or(InboxInfo {
		provider: None,
		exchanges: Vec::new(),
	});
	// JS truthiness: an empty provider counts as none.
	let provider = inbox.provider.as_deref().filter(|p| !p.is_empty());
	let spf_role = |vendor: &str| match provider {
		Some(p) if related(p, vendor) => SenderRole::InboxAndSend,
		_ => SenderRole::Send,
	};

	// Insertion-ordered map vendor name → item (`Map` in TS).
	let mut senders: Vec<SenderItem> = Vec::new();
	fn find<'a>(senders: &'a mut [SenderItem], vendor: &str) -> Option<&'a mut SenderItem> {
		senders.iter_mut().find(|s| s.vendor == vendor)
	}

	let mut unnamed_includes: Vec<&String> = Vec::new();
	let mut mapped_hosts: Vec<&str> = Vec::new();
	for include in &spf.includes {
		let Some(vendor) = map_spf_include_to_vendor(include) else {
			unnamed_includes.push(include);
			continue;
		};
		mapped_hosts.push(include);
		let evidence = SenderEvidence {
			kind: EvidenceType::SpfInclude,
			value: include.clone(),
		};
		match find(&mut senders, vendor.name) {
			Some(item) => item.evidence.push(evidence),
			None => senders.push(SenderItem {
				vendor: vendor.name.into(),
				role: spf_role(vendor.name),
				confidence: Confidence::High,
				leftover: false,
				evidence: vec![evidence],
			}),
		}
	}

	for nested in &nested_spf {
		let Some(vendor) = map_spf_include_to_vendor(&nested.nested_host) else {
			continue;
		};
		mapped_hosts.push(&nested.original_host);
		let evidence = SenderEvidence {
			kind: EvidenceType::NestedSpfInclude,
			value: format!("{} → {}", nested.original_host, nested.nested_host),
		};
		match find(&mut senders, vendor.name) {
			Some(item) => item.evidence.push(evidence),
			None => senders.push(SenderItem {
				vendor: vendor.name.into(),
				role: spf_role(vendor.name),
				confidence: Confidence::High,
				leftover: false,
				evidence: vec![evidence],
			}),
		}
	}

	if dkim.published
		&& let Some(selector) = dkim.selector.as_deref().filter(|s| !s.is_empty())
	{
		let present: Vec<&str> = senders.iter().map(|s| s.vendor.as_str()).collect();
		if let (Some(vendor), _) = map_dkim_selector_to_vendor(selector, &present) {
			let evidence = SenderEvidence {
				kind: EvidenceType::DkimSelector,
				value: selector.into(),
			};
			match find(&mut senders, vendor.name) {
				Some(item) => item.evidence.push(evidence),
				None => senders.push(SenderItem {
					vendor: vendor.name.into(),
					role: SenderRole::DkimOnly,
					confidence: Confidence::Medium,
					leftover: false,
					evidence: vec![evidence],
				}),
			}
		}
	}

	let remaining_unknown: Vec<String> = unnamed_includes
		.into_iter()
		.filter(|include| !mapped_hosts.contains(&include.as_str()))
		.cloned()
		.collect();
	for unknown in &remaining_unknown {
		if find(&mut senders, unknown).is_none() {
			senders.push(SenderItem {
				vendor: unknown.clone(),
				role: SenderRole::Send,
				confidence: Confidence::Low,
				leftover: false,
				evidence: vec![SenderEvidence {
					kind: EvidenceType::SpfInclude,
					value: unknown.clone(),
				}],
			});
		}
	}

	if let Some(p) = provider {
		let lower = p.to_lowercase();
		if let Some(vendor) = VENDOR_CATALOG
			.iter()
			.find(|v| lower.contains(&v.name.to_lowercase()))
			&& let Some(item) = find(&mut senders, vendor.name)
			&& item.role == SenderRole::Send
		{
			item.role = SenderRole::InboxAndSend;
		}
	}

	if dkim.published {
		for item in &mut senders {
			if item.role == SenderRole::Send
				&& !item
					.evidence
					.iter()
					.any(|e| e.kind == EvidenceType::DkimSelector)
				&& matches!(
					item.vendor.as_str(),
					"Mailchimp" | "SendGrid" | "Zendesk" | "HubSpot"
				) {
				item.leftover = true;
			}
		}
	}

	let named: Vec<&SenderItem> = senders
		.iter()
		.filter(|s| s.confidence != Confidence::Low)
		.collect();
	let wide_open = spf.published && spf.qualifier.as_deref() == Some("+all");
	let ip_only = named.is_empty()
		&& (!spf.ip4.is_empty() || !spf.ip6.is_empty() || !remaining_unknown.is_empty());
	let names = |list: &[&SenderItem], sep: &str| {
		list.iter()
			.map(|s| s.vendor.as_str())
			.collect::<Vec<_>>()
			.join(sep)
	};
	let all: Vec<&SenderItem> = senders.iter().collect();

	let (verdict, headline, summary) = if wide_open {
		(
			WhoSendsVerdict::WideOpen,
			"Anyone on the internet is authorized to send".to_string(),
			"Your SPF record contains '+all', explicitly permitting all IP addresses globally to send email pretending to be your domain.".to_string(),
		)
	} else if !spf.published {
		(
			WhoSendsVerdict::Unpublished,
			"No sending policy — we can’t see who is authorized".to_string(),
			"No SPF record is published. We cannot determine which email service providers are authorized to send on behalf of this domain.".to_string(),
		)
	} else if ip_only {
		(
			WhoSendsVerdict::Opaque,
			"Sending IPs are listed, but we can’t name the vendor".to_string(),
			format!(
				"SPF authorizes {} direct IP range(s) without named ESP includes. Sending is tied to dedicated IP infrastructure.",
				spf.ip4.len() + spf.ip6.len()
			),
		)
	} else if senders.len() >= 4 {
		(
			WhoSendsVerdict::Crowded,
			format!("{} services can send as {domain}", senders.len()),
			format!(
				"{} distinct service providers are authorized to send email for {domain}. Multiple active includes increase SPF lookup limits and security surface area.",
				senders.len()
			),
		)
	} else if provider.is_none() && !senders.is_empty() {
		let list = names(&all, ", ");
		(
			WhoSendsVerdict::SendOnly,
			format!("Mail is sent via {list}. This domain does not receive mail."),
			format!(
				"No MX records were found. This domain is configured exclusively for outbound transactional or marketing email via {list}."
			),
		)
	} else if let Some(p) = provider
		&& !named.is_empty()
		&& named.iter().all(|s| related(&s.vendor, p))
	{
		(
			WhoSendsVerdict::SingleStack,
			format!("{p} receives and sends this company’s mail"),
			format!(
				"Both inbound mailbox routing and outbound sender authorization are consolidated entirely on {p}."
			),
		)
	} else if !senders.is_empty() {
		let non_inbox: Vec<&SenderItem> = senders
			.iter()
			.filter(|s| Some(s.vendor.as_str()) != inbox.provider.as_deref())
			.collect();
		let list = if non_inbox.is_empty() {
			names(&all, " and ")
		} else {
			names(&non_inbox, " and ")
		};
		(
			WhoSendsVerdict::SplitStack,
			match provider {
				Some(p) => format!("{p} inbox. Mail is sent via {list}."),
				None => format!("Mail is sent via {list}."),
			},
			format!(
				"{} provider(s) are authorized to send as {domain}. Inbound mail routing and outbound delivery operate across separate stacks.",
				senders.len()
			),
		)
	} else {
		(
			WhoSendsVerdict::Unpublished,
			"No sending policy — we can’t see who is authorized".to_string(),
			"The SPF record does not specify any authorized sender mechanisms.".to_string(),
		)
	};

	let subdomain_note = (dmarc_subdomain_policy.as_deref() == Some("none")
		&& dmarc_policy.as_deref() == Some("reject"))
	.then(|| {
		"Note: Root domain has 'p=reject', but subdomains have 'sp=none' and can be spoofed by unauthorized senders."
			.to_string()
	});

	let step = |title: &str, body: &str, href: &str| WhoSendsNextStep {
		title: title.into(),
		body: body.into(),
		href: href.into(),
	};
	let next_step = if senders.iter().any(|s| s.vendor == "Reloop") {
		step(
			"Reloop is authorized",
			"Reloop is already configured in your SPF records. Verify and monitor sending reputation in your dashboard.",
			"/dashboard",
		)
	} else if verdict == WhoSendsVerdict::WideOpen {
		step(
			"Fix '+all' SPF open door",
			"Replace '+all' with '~all' or '-all' and configure a strict DMARC policy to protect your domain from impersonation.",
			"/dashboard/signup",
		)
	} else if verdict == WhoSendsVerdict::Crowded || senders.iter().any(|s| s.leftover) {
		step(
			"Clean up leftover sending vendors",
			"Consolidate unused third-party ESP includes into a single Reloop sending record to eliminate SPF lookup limit errors.",
			"/dashboard/signup",
		)
	} else if verdict == WhoSendsVerdict::SingleStack {
		step(
			"Send product email with Reloop",
			"Keep your Google Workspace / Microsoft 365 inbox for team communication while sending transactional and broadcast emails reliably through Reloop.",
			"/dashboard/signup",
		)
	} else {
		step(
			"Consolidate sending infrastructure with Reloop",
			"Replace multiple sending vendors with Reloop's developer-first SMTP and API platform for 100% inbox placement.",
			"/dashboard/signup",
		)
	};

	WhoSendsReport {
		domain,
		resolved_at: resolved_at.unwrap_or_else(js::iso_now),
		response_time_ms,
		verdict,
		headline,
		summary,
		disclaimer: DISCLAIMER.into(),
		inbox,
		senders,
		unnamed: UnnamedSenders {
			ip4: spf.ip4,
			ip6: spf.ip6,
			includes: remaining_unknown,
		},
		spf: WhoSendsSpf {
			published: spf.published,
			qualifier: spf.qualifier,
			lookup_count: spf.lookup_count,
			raw_record: spf.raw_record,
		},
		next_step,
		subdomain_note,
	}
}

/// Why `checkWhoSends` refused the input (its `Error` message).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhoSendsInputError {
	Empty,
	NotADomain,
}

impl WhoSendsInputError {
	pub fn message(self) -> &'static str {
		match self {
			Self::Empty => "Please enter a domain name (e.g. stripe.com).",
			Self::NotADomain => {
				"Enter a valid domain name (e.g. stripe.com). An IP address does not have sender records."
			}
		}
	}
}

/// The domain `checkWhoSends` inspects (address → domain, then cleaned).
pub fn who_sends_domain(raw: &str) -> Result<String, WhoSendsInputError> {
	let mut input = js::trim(raw);
	if input.is_empty() {
		return Err(WhoSendsInputError::Empty);
	}
	if let Some(at) = input.rfind('@') {
		input = &input[at + 1..];
	}
	let domain = clean_domain_input(input);
	if domain.is_empty() || js::is_ip(&domain) {
		return Err(WhoSendsInputError::NotADomain);
	}
	Ok(domain)
}

/// `checkWhoSends`: the auth check, then one level of unmatched includes.
/// At most 17 + 10 DNS queries, all through `dns`.
pub async fn check_who_sends<D: AuthDns>(
	dns: &D,
	raw: &str,
) -> Result<WhoSendsReport, WhoSendsInputError> {
	let domain = who_sends_domain(raw)?;
	let start = Instant::now();
	let report = check_domain_auth(dns, &domain, None)
		.await
		.map_err(|_| WhoSendsInputError::NotADomain)?;
	let unmatched: Vec<String> = report
		.spf
		.includes
		.iter()
		.filter(|include| map_spf_include_to_vendor(include).is_none())
		.cloned()
		.collect();
	let nested_spf = if unmatched.is_empty() {
		Vec::new()
	} else {
		resolve_nested_spf_includes(dns, &unmatched).await
	};
	let response_time_ms = start.elapsed().as_millis() as u64;
	Ok(identify_senders(IdentifySendersInput {
		domain,
		inbox: Some(InboxInfo {
			provider: report.mx.provider,
			exchanges: report.mx.records.into_iter().map(|r| r.exchange).collect(),
		}),
		spf: SenderSpf {
			published: report.spf.published,
			qualifier: report.spf.qualifier,
			lookup_count: report.spf.lookup_count,
			includes: report.spf.includes,
			ip4: report.spf.ip4,
			ip6: report.spf.ip6,
			raw_record: report.spf.raw_record,
		},
		dkim: SenderDkim {
			published: report.dkim.published,
			selector: report.dkim.selector,
			key_length: report.dkim.key_length,
		},
		nested_spf,
		dmarc_subdomain_policy: report.dmarc.subdomain_policy,
		dmarc_policy: report.dmarc.policy,
		response_time_ms,
		resolved_at: Some(js::iso_now()),
	}))
}
