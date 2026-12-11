//! `check-rdns.ts`: PTR and forward confirmation for the connecting IP, and
//! the HELO name from the Received header. Only DNS questions are asked;
//! nothing connects to the IP.

use std::net::IpAddr;

use reloop_dns::Lookup;

use super::{
	super::{
		super::blocklist_check::input::is_private_or_reserved_ipv4,
		mime::ParsedEmail,
		report::{CheckItem, CheckStatus},
	},
	dns::AnalyzerDns,
};

const RDNS_TITLE: &str = "Reverse DNS (PTR & FCrDNS)";
const HELO_TITLE: &str = "HELO/EHLO Hostname";

pub struct RdnsCheck {
	pub rdns_item: CheckItem,
	pub helo_item: CheckItem,
}

/// Local, loopback, private or documentation IPv4 (or none): skipped.
pub fn is_local_ip(ip: Option<&str>) -> bool {
	match ip {
		None => true,
		Some(ip) => {
			ip.is_empty()
				|| ip.starts_with("127.")
				|| ip == "::1"
				|| ip == "0.0.0.0"
				|| is_private_or_reserved_ipv4(ip)
		}
	}
}

async fn lookup_ptr<D: AnalyzerDns>(dns: &D, ip: &str) -> (Option<String>, bool) {
	let Ok(addr) = ip.parse::<IpAddr>() else {
		return (None, false);
	};
	let Lookup::Answer(names) = dns.ptr(addr).await else {
		return (None, false);
	};
	let Some(host) = names.into_iter().next() else {
		return (None, false);
	};
	let confirmed = match addr {
		IpAddr::V6(_) => match dns.aaaa(&host).await {
			Lookup::Answer(addrs) => addrs.iter().any(|a| a.to_string() == ip),
			_ => false,
		},
		IpAddr::V4(_) => match dns.a(&host).await {
			Lookup::Answer(addrs) => addrs.iter().any(|a| a.to_string() == ip),
			_ => false,
		},
	};
	(Some(host), confirmed)
}

pub async fn check_rdns<D: AnalyzerDns>(email: &ParsedEmail, dns: &D) -> RdnsCheck {
	let ip = email.connecting_ip.as_deref();
	let helo = email.helo_domain.as_deref();

	if is_local_ip(ip) {
		return RdnsCheck {
			rdns_item: CheckItem::new(
				"auth-rdns",
				RDNS_TITLE,
				0.0,
				CheckStatus::Info,
				"Sending IP is local, documentation, or private; rDNS check was skipped.",
			)
			.details(vec![match ip {
				Some(ip) if !ip.is_empty() => format!("Connecting IP: {ip}"),
				_ => "No connecting IP detected".into(),
			}]),
			helo_item: CheckItem::new(
				"auth-helo",
				HELO_TITLE,
				0.0,
				CheckStatus::Info,
				match helo {
					Some(h) if !h.is_empty() => format!("HELO/EHLO domain provided: \"{h}\"."),
					_ => "No HELO banner recorded.".into(),
				},
			),
		};
	}
	let ip = ip.unwrap_or_default();
	let (ptr, confirmed) = lookup_ptr(dns, ip).await;

	let rdns_item = match ptr {
		None => CheckItem::new(
			"auth-rdns",
			RDNS_TITLE,
			-1.5,
			CheckStatus::Fail,
			format!("No reverse DNS (PTR record) found for connecting IP {ip}."),
		)
		.details(vec![
			format!("IP Address: {ip}"),
			"Mail servers without reverse DNS are blocked or placed in spam by major inbox providers (Google, Yahoo, Microsoft).".into(),
		])
		.recommendations(vec![format!(
			"Contact your hosting provider or ISP to set up a PTR record for {ip} pointing to your mail server hostname."
		)]),
		Some(host) if !confirmed => CheckItem::new(
			"auth-rdns",
			RDNS_TITLE,
			-0.5,
			CheckStatus::Warn,
			format!("PTR record points to \"{host}\", but forward-confirmation (FCrDNS) failed to resolve back to {ip}."),
		)
		.details(vec![
			format!("IP Address: {ip}"),
			format!("PTR Hostname: {host}"),
			format!("Forward check: \"{host}\" does not resolve back to {ip}"),
		])
		.recommendations(vec![format!(
			"Create an A/AAAA record for \"{host}\" pointing to {ip} so that reverse and forward DNS match."
		)]),
		Some(host) => CheckItem::new(
			"auth-rdns",
			RDNS_TITLE,
			0.0,
			CheckStatus::Pass,
			format!("Reverse DNS is correctly configured and forward-confirmed ({host} ↔ {ip})."),
		)
		.details(vec![
			format!("Connecting IP: {ip}"),
			format!("PTR Hostname: {host}"),
			"Forward-Confirmed Reverse DNS (FCrDNS): Valid".into(),
		]),
	};

	let helo_item = match helo.filter(|h| !h.is_empty()) {
		None => CheckItem::new(
			"auth-helo",
			HELO_TITLE,
			0.0,
			CheckStatus::Info,
			"HELO/EHLO banner was not recorded.",
		),
		Some(h) if h.to_lowercase() == "localhost" || h == "127.0.0.1" || h.contains("localdomain") => {
			CheckItem::new(
				"auth-helo",
				HELO_TITLE,
				-0.5,
				CheckStatus::Warn,
				format!("HELO hostname \"{h}\" is generic or localhost."),
			)
			.details(vec![format!("Reported HELO: {h}")])
			.recommendations(vec![
				"Configure your MTA (Postfix, Exim, KumoMTA) to announce a fully qualified domain name (FQDN) in HELO/EHLO.".into(),
			])
		}
		Some(h) => CheckItem::new(
			"auth-helo",
			HELO_TITLE,
			0.0,
			CheckStatus::Pass,
			format!("HELO/EHLO announced valid hostname: \"{h}\"."),
		)
		.details(vec![format!("Reported HELO: {h}")]),
	};

	RdnsCheck {
		rdns_item,
		helo_item,
	}
}
