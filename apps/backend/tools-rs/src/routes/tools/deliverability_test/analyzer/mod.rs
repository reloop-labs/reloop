//! `analyzer/index.ts`: parse the message, run the checks, score it.
//!
//! Split in two so CPU work stays off the async runtime: [`prepare`] (MIME,
//! body, content and link extraction; run it on a blocking thread) and
//! [`analyze`] (DNS, DNSBL and link probes).

pub mod blacklists;
pub mod body;
pub mod content;
pub mod dkim;
pub mod dmarc;
pub mod dns;
pub mod links;
pub mod rdns;
pub mod score;
pub mod spf;

use self::{
	dns::AnalyzerDns,
	links::{Link, Prober},
	score::Categorized,
};
use super::{
	super::blocklist_check::query::DnsblDns,
	js::round_fixed,
	mime::{ParseError, ParsedEmail, parse_mime},
	report::{CategoryResult, CheckStatus, DeliverabilityReport},
};

/// The message and the checks that need nothing but the message.
pub struct Prepared {
	pub email: ParsedEmail,
	pub body: CategoryResult,
	pub content: CategoryResult,
	pub links: Vec<Link>,
}

pub fn prepare(raw: &str) -> Result<Prepared, ParseError> {
	let email = parse_mime(raw)?;
	Ok(Prepared {
		body: body::check_body(&email),
		content: content::check_content(&email),
		links: links::extract_links(&email),
		email,
	})
}

/// What the network checks talk to.
pub struct Network<'a, D, Z, P> {
	pub dns: &'a D,
	pub dnsbl: &'a Z,
	pub dqs_key: Option<&'a str>,
	pub prober: &'a P,
}

/// The authentication checks as one category (`Authentication & Identity`).
pub async fn signature<D: AnalyzerDns>(email: &ParsedEmail, dns: &D) -> CategoryResult {
	let (spf, dkim, rdns) = tokio::join!(
		spf::check_spf(email, dns),
		dkim::check_dkim(email, dns),
		rdns::check_rdns(email, dns)
	);
	let dmarc = dmarc::check_dmarc(email, &spf, &dkim, dns).await;
	let items = vec![
		spf.item,
		dkim.item,
		dmarc.item,
		rdns.rdns_item,
		rdns.helo_item,
	];
	let mark: f64 = items.iter().fold(0.0, |sum, item| sum + item.mark);
	let status = if items.iter().any(|i| i.status == CheckStatus::Fail) {
		CheckStatus::Fail
	} else if items.iter().any(|i| i.status == CheckStatus::Warn) {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	};
	CategoryResult {
		id: "signature".into(),
		title: "Authentication & Identity".into(),
		mark: round_fixed(mark, 1).max(-6.0),
		status,
		items,
	}
}

pub async fn analyze<D: AnalyzerDns, Z: DnsblDns, P: Prober>(
	prepared: Prepared,
	network: Network<'_, D, Z, P>,
) -> DeliverabilityReport {
	let Prepared {
		email,
		body,
		content,
		links,
	} = prepared;
	let signature = signature(&email, network.dns).await;
	let (blacklists, links) = tokio::join!(
		blacklists::check_blacklists(&email, network.dnsbl, network.dqs_key),
		links::check_links(&links, network.prober)
	);
	score::compute_score(
		&email,
		Categorized {
			signature,
			blacklists,
			content,
			body,
			links: links.category,
		},
	)
}
