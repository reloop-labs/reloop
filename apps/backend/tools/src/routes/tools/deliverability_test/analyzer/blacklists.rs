//! `check-blacklists.ts`: the connecting IP against every IP DNSBL and the
//! From / Return-Path domains against the URI lists, through the shared
//! blocklist query code (DNSBL resolver only; names are always
//! `<subject>.<fixed zone>`).

use futures_util::future::join_all;

use super::{
	super::{
		super::blocklist_check::{
			providers::{IP_PROVIDERS, Impact, ListType},
			query::{DnsblDns, DnsblItemResult, ListingStatus, query_name, query_one, reverse_ip},
			query_domain_lists,
		},
		mime::ParsedEmail,
		report::{CategoryResult, CheckItem, CheckStatus},
	},
	rdns::is_local_ip,
};

pub async fn check_blacklists<Z: DnsblDns>(
	email: &ParsedEmail,
	zones: &Z,
	dqs_key: Option<&str>,
) -> CategoryResult {
	let ip = email.connecting_ip.as_deref();
	let local = is_local_ip(ip);

	let ip_results: Vec<DnsblItemResult> = match ip {
		Some(ip) if !local => {
			let reversed = reverse_ip(ip);
			join_all(IP_PROVIDERS.iter().map(|provider| {
				let name = query_name(&reversed, provider, dqs_key);
				async move { query_one(zones, &name, ip, provider, dqs_key).await }
			}))
			.await
		}
		_ => Vec::new(),
	};

	let mut domains: Vec<String> = Vec::new();
	if !email.from.domain.is_empty() {
		domains.push(email.from.domain.to_lowercase());
	}
	if let Some(rp) = email.return_path.as_deref()
		&& rp.contains('@')
		&& let Some(domain) = rp.split('@').nth(1).filter(|d| !d.is_empty())
	{
		let domain = domain.to_lowercase();
		if !domains.contains(&domain) {
			domains.push(domain);
		}
	}
	let domain_results: Vec<DnsblItemResult> = join_all(
		domains
			.iter()
			.map(|domain| query_domain_lists(zones, domain, dqs_key)),
	)
	.await
	.into_iter()
	.flatten()
	.collect();

	let mut items = Vec::new();
	let mut listed = 0;
	let mut clean = 0;
	let mut errors = 0;
	let mut total: f64 = 0.0;
	for result in ip_results.iter().chain(domain_results.iter()) {
		match result.status {
			ListingStatus::Listed => {
				listed += 1;
				let penalty = match result.impact {
					Impact::High if result.list_type == ListType::Ip => -2.5,
					Impact::High => -2.0,
					Impact::Medium => -1.0,
					Impact::Low => -0.5,
				};
				total += penalty;
				let target = result
					.listed_targets
					.first()
					.filter(|t| !t.is_empty())
					.cloned()
					.unwrap_or_else(|| result.host.clone());
				let codes = result.response_codes.join(", ");
				let mut details = vec![
					format!("Target: {target}"),
					format!(
						"Response codes: {}",
						if codes.is_empty() {
							"Listed"
						} else {
							codes.as_str()
						}
					),
				];
				if let Some(txt) = result.txt_record.as_deref().filter(|t| !t.is_empty()) {
					details.push(format!("TXT Record: {txt}"));
				}
				details.push(format!("Delisting URL: {}", result.delist_url));
				items.push(
					CheckItem::new(
						format!("dnsbl-{}", result.id),
						format!("{} ({target})", result.name),
						penalty,
						CheckStatus::Fail,
						format!("Listed on {}. {}", result.name, result.description),
					)
					.details(details)
					.recommendations(vec![format!(
						"Visit {} to review listing reasons and request removal.",
						result.delist_url
					)]),
				);
			}
			ListingStatus::NotListed => clean += 1,
			ListingStatus::Error => errors += 1,
			ListingStatus::Skipped => {}
		}
	}

	if listed == 0 {
		if !ip_results.is_empty() {
			items.push(
				CheckItem::new(
					"dnsbl-ip-clean",
					format!("IP Reputation ({clean} DNSBLs clean)"),
					0.0,
					CheckStatus::Pass,
					format!(
						"Sending IP {} is not listed on any of the queried IP blocklists.",
						ip.unwrap_or_default()
					),
				)
				.details(vec![format!(
					"Checked {} major IP blocklists (Spamhaus, Barracuda, SpamCop, etc.).",
					ip_results.len()
				)]),
			);
		}
		if !domain_results.is_empty() {
			items.push(
				CheckItem::new(
					"dnsbl-domain-clean",
					"Domain Reputation (Clean)",
					0.0,
					CheckStatus::Pass,
					"Sender domains are not listed on domain URI blocklists (Spamhaus DBL, URIBL, SURBL).",
				)
				.details(
					domains
						.iter()
						.map(|d| format!("Domain clean: {d}"))
						.collect(),
				),
			);
		}
		if local {
			items.push(CheckItem::new(
				"dnsbl-skipped",
				"IP Blocklist Check",
				0.0,
				CheckStatus::Info,
				"Sending IP is local, private, or a documentation test address; IP DNSBL queries were skipped.",
			));
		}
	}
	if errors > 0 {
		items.push(CheckItem::new(
			"dnsbl-inconclusive-notes",
			"Inconclusive DNSBL Queries",
			0.0,
			CheckStatus::Info,
			format!("{errors} blocklist query(ies) returned timeouts or refused responses. Inconclusive queries are not treated as clean."),
		));
	}

	let status = if listed > 0 {
		CheckStatus::Fail
	} else if errors > 0 && clean == 0 {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	};
	CategoryResult {
		id: "blacklists".into(),
		title: "Blacklists / DNSBL".into(),
		mark: total.max(-10.0),
		status,
		items,
	}
}
