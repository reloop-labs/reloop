//! A recorded-DNS [`CheckDns`] for tests, and the fixture the golden files in
//! `testdata/` were recorded against in TS (`lookupMx` / `lookupDnsbl` mocks
//! and a `Resolver.prototype.resolve4` spy with the same tables).

use std::{
	collections::{HashMap, HashSet},
	net::Ipv4Addr,
	sync::{
		Mutex,
		atomic::{AtomicUsize, Ordering},
	},
};

use super::dns::{CheckDns, DnsblLookup, MxLookup, inspect_mx_infrastructure};

#[derive(Default)]
pub struct FakeDns {
	pub mx: HashMap<String, MxLookup>,
	pub listed: HashSet<String>,
	pub a: HashMap<String, Vec<Ipv4Addr>>,
	pub mx_calls: AtomicUsize,
	pub mx_domains: Mutex<Vec<String>>,
}

impl FakeDns {
	/// The golden fixture.
	pub fn golden() -> Self {
		let ok = |hosts: &[&str]| MxLookup::Ok(hosts.iter().map(|h| h.to_string()).collect());
		let mut fake = Self::default();
		for (domain, mx) in [
			(
				"temp-mail.org",
				ok(&["mx1.temp-mail.org", "mx2.temp-mail.org"]),
			),
			("acme.com", ok(&["mail.acme.com"])),
			("reloop.sh", ok(&["aspmx.l.google.com"])),
			("tempmail.com", ok(&["mx.tempmail.com"])),
			("gmail.com", ok(&["gmail-smtp-in.l.google.com"])),
			("mailinator.com", ok(&["mail.mailinator.com"])),
			("xn--mnchen-3ya.de", ok(&["mx.xn--mnchen-3ya.de"])),
			("company.com", ok(&["mx.company.com"])),
			(
				"unknown-rotating-temp.xyz",
				ok(&["mx.unknown-rotating-temp.xyz"]),
			),
			("brand-new-stealth-domain.io", ok(&["mx1.1secmail.com"])),
			("vanity-domain.xyz", ok(&["mail.vanity-domain.xyz"])),
			("acme.corp", ok(&["mx.acme.corp"])),
			("nomx.com", MxLookup::Empty),
			("nomx2.com", MxLookup::Empty),
			("mxerror.com", MxLookup::Error),
			("zoho.com", ok(&["mx.zoho.com"])),
			(
				"outlook.com",
				ok(&["outlook-com.olc.protection.outlook.com"]),
			),
		] {
			fake.mx.insert(domain.into(), mx);
		}
		fake.listed.insert("unknown-rotating-temp.xyz".into());
		for (host, ip) in [
			("mail.vanity-domain.xyz", Ipv4Addr::new(134, 199, 178, 234)),
			("nomx.com", Ipv4Addr::new(93, 184, 216, 34)),
			("mx.acme.corp", Ipv4Addr::new(1, 2, 3, 4)),
		] {
			fake.a.insert(host.into(), vec![ip]);
		}
		fake
	}
}

impl CheckDns for FakeDns {
	async fn mx(&self, domain: &str) -> MxLookup {
		self.mx_calls.fetch_add(1, Ordering::SeqCst);
		self.mx_domains.lock().unwrap().push(domain.to_string());
		self.mx.get(domain).cloned().unwrap_or(MxLookup::Empty)
	}

	async fn dnsbl(&self, domain: &str) -> DnsblLookup {
		let listed = self.listed.contains(domain);
		DnsblLookup {
			listed,
			records: if listed {
				vec!["127.0.0.4".into()]
			} else {
				Vec::new()
			},
		}
	}

	async fn disposable_mx(&self, mx_hosts: &[String]) -> bool {
		inspect_mx_infrastructure(mx_hosts, |host| async move {
			self.a.get(&host).cloned().unwrap_or_default()
		})
		.await
	}

	async fn implicit_mx(&self, domain: &str) -> bool {
		self.a.get(domain).is_some_and(|ips| !ips.is_empty())
	}
}
