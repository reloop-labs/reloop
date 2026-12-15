//! A port of `src/utils/dns-record-generator.ts` (and `DNSTypes.DNSRecord`).

use crate::{
	config::{Config, constants::MX_PRIORITY},
	shared::{
		dkim_key::{clean_public_key, generate_dkim_key_pair},
		domain_formatter::{get_domain_host, get_domain_sub_string, get_receiving_mx_name},
	},
};

/// `DNSTypes.DNSRecordType` values (the `dns_record_type` enum).
pub mod record_type {
	pub const CNAME: &str = "CNAME";
	pub const MX: &str = "MX";
	pub const TXT: &str = "TXT";
}

/// `DNSTypes.DNSRecord`: a record to publish, before it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedRecord {
	/// `type`: `TXT`, `MX`, `CNAME`.
	pub record_type: &'static str,
	pub name: String,
	pub fqdn: String,
	pub value: String,
	/// Always `Auto`.
	pub ttl: String,
	pub priority: Option<i32>,
	/// Only on the DKIM record.
	pub private_key: Option<String>,
}

const AUTO: &str = "Auto";

/// `generateDKIMRecord(domain, rootDomain)`: `domain` is the sub string
/// (`@` for apex).
pub async fn generate_dkim_record(
	config: &Config,
	domain: &str,
	root_domain: &str,
) -> anyhow::Result<GeneratedRecord> {
	let pair = generate_dkim_key_pair().await?;
	Ok(dkim_record_from_public_key(
		config,
		domain,
		root_domain,
		&pair.public_key,
		pair.private_key,
	))
}

/// The DKIM record for an existing key pair (the pure part of
/// [`generate_dkim_record`]).
pub fn dkim_record_from_public_key(
	config: &Config,
	domain: &str,
	root_domain: &str,
	public_key_pem: &str,
	private_key: String,
) -> GeneratedRecord {
	let value = format!("v=DKIM1; k=rsa; p={}", clean_public_key(public_key_pem));
	let name = if domain == "@" {
		format!("{}._domainkey", config.dkim_selector)
	} else {
		format!("{}._domainkey.{domain}", config.dkim_selector)
	};
	GeneratedRecord {
		record_type: record_type::TXT,
		fqdn: format!("{name}.{root_domain}"),
		name,
		value,
		ttl: AUTO.into(),
		priority: None,
		private_key: Some(private_key),
	}
}

/// `generateSPFRecord`.
pub fn generate_spf_record(config: &Config, domain: &str, root_domain: &str) -> GeneratedRecord {
	let is_apex = domain == "@";
	GeneratedRecord {
		record_type: record_type::TXT,
		name: if is_apex { "@".into() } else { domain.into() },
		fqdn: if is_apex {
			root_domain.into()
		} else {
			format!("{domain}.{root_domain}")
		},
		value: format!("v=spf1 include:{} -all", config.host_domain),
		ttl: AUTO.into(),
		priority: None,
		private_key: None,
	}
}

/// `generateDMARCRecord`.
pub fn generate_dmarc_record(domain: &str, root_domain: &str) -> GeneratedRecord {
	let name = if domain == "@" {
		"_dmarc".to_string()
	} else {
		format!("_dmarc.{domain}")
	};
	GeneratedRecord {
		record_type: record_type::TXT,
		fqdn: format!("{name}.{root_domain}"),
		name,
		value: "v=DMARC1; p=reject;".into(),
		ttl: AUTO.into(),
		priority: None,
		private_key: None,
	}
}

/// `generateMXRecord(name, rootDomain, host?)`: `host` defaults to
/// HOST_DOMAIN (`host || HOST_DOMAIN`, so an empty host does too).
pub fn generate_mx_record(
	config: &Config,
	name: &str,
	root_domain: &str,
	host: Option<&str>,
) -> GeneratedRecord {
	let is_apex = name == "@"
		|| name.is_empty()
		|| name == root_domain
		|| name.to_lowercase() == root_domain.to_lowercase();
	GeneratedRecord {
		record_type: record_type::MX,
		name: if is_apex { "@".into() } else { name.into() },
		// Apex MX must resolve the zone apex — never "@.example.com".
		fqdn: if is_apex {
			root_domain.into()
		} else {
			format!("{name}.{root_domain}")
		},
		value: host
			.filter(|h| !h.is_empty())
			.unwrap_or(&config.host_domain)
			.to_string(),
		ttl: AUTO.into(),
		priority: Some(MX_PRIORITY),
		private_key: None,
	}
}

/// `generateReceivingMXRecord(hostDomain, rootDomain, receivingName)`:
/// value `inbound.{hostDomain}`.
pub fn generate_receiving_mx_record(
	config: &Config,
	host_domain: &str,
	root_domain: &str,
	receiving_name: &str,
) -> GeneratedRecord {
	let inbound_host = format!("inbound.{host_domain}");
	generate_mx_record(config, receiving_name, root_domain, Some(&inbound_host))
}

/// `generateReceivingMXRecordForDomain(domain, hostDomain = HOST_DOMAIN)`.
pub fn generate_receiving_mx_record_for_domain(
	config: &Config,
	domain: &str,
	host_domain: Option<&str>,
) -> GeneratedRecord {
	generate_receiving_mx_record(
		config,
		host_domain.unwrap_or(&config.host_domain),
		&get_domain_host(domain),
		&get_receiving_mx_name(domain),
	)
}

/// `generateAllDNSRecords`'s result.
#[derive(Debug, Clone)]
pub struct SendingRecords {
	pub spf_record: GeneratedRecord,
	pub dmarc_record: GeneratedRecord,
	pub dkim_record: GeneratedRecord,
}

/// `generateAllDNSRecords(domain)`: SPF, DKIM and DMARC (no MX).
pub async fn generate_all_dns_records(
	config: &Config,
	domain: &str,
) -> anyhow::Result<SendingRecords> {
	let sub = get_domain_sub_string(domain);
	let host = get_domain_host(domain);
	let dkim_record = generate_dkim_record(config, &sub, &host).await?;
	Ok(SendingRecords {
		spf_record: generate_spf_record(config, &sub, &host),
		dmarc_record: generate_dmarc_record(&sub, &host),
		dkim_record,
	})
}

/// `generateTrackingCNAMERecord(trackingSubdomain, rootDomain)`: value
/// TRACKING_DOMAIN.
pub fn generate_tracking_cname_record(
	config: &Config,
	tracking_subdomain: &str,
	root_domain: &str,
) -> GeneratedRecord {
	GeneratedRecord {
		record_type: record_type::CNAME,
		name: tracking_subdomain.into(),
		fqdn: format!("{tracking_subdomain}.{root_domain}"),
		value: config.tracking_domain.clone(),
		ttl: AUTO.into(),
		priority: None,
		private_key: None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `dns-record-generator.test.ts`.
	#[test]
	fn mx_records() {
		let config = Config::for_tests();
		let record = generate_mx_record(&config, "@", "example.com", Some("inbound.reloop.sh"));
		assert_eq!(record.name, "@");
		assert_eq!(record.fqdn, "example.com");
		assert_eq!(record.value, "inbound.reloop.sh");
		assert_eq!(record.priority, Some(10));
		let record = generate_mx_record(&config, "send", "example.com", Some("reloop.sh"));
		assert_eq!(
			(
				record.name.as_str(),
				record.fqdn.as_str(),
				record.value.as_str()
			),
			("send", "send.example.com", "reloop.sh")
		);
	}

	#[test]
	fn receiving_mx_for_domains() {
		let config = Config::for_tests();
		let apex =
			generate_receiving_mx_record_for_domain(&config, "example.com", Some("reloop.sh"));
		assert_eq!(
			(apex.name.as_str(), apex.fqdn.as_str(), apex.value.as_str()),
			("@", "example.com", "inbound.reloop.sh")
		);
		let sub =
			generate_receiving_mx_record_for_domain(&config, "mail.example.com", Some("reloop.sh"));
		assert_eq!(
			(sub.name.as_str(), sub.fqdn.as_str(), sub.value.as_str()),
			("mail", "mail.example.com", "inbound.reloop.sh")
		);
	}

	#[test]
	fn sending_records() {
		let config = Config::for_tests();
		let spf = generate_spf_record(&config, "@", "example.com");
		assert_eq!(spf.record_type, "TXT");
		assert_eq!(spf.value, "v=spf1 include:reloop.sh -all");
		assert_eq!((spf.name.as_str(), spf.fqdn.as_str()), ("@", "example.com"));
		let dmarc = generate_dmarc_record("send", "example.com");
		assert_eq!(
			(
				dmarc.name.as_str(),
				dmarc.fqdn.as_str(),
				dmarc.value.as_str()
			),
			(
				"_dmarc.send",
				"_dmarc.send.example.com",
				"v=DMARC1; p=reject;"
			)
		);
		let dkim = dkim_record_from_public_key(
			&config,
			"@",
			"example.com",
			"-----BEGIN PUBLIC KEY-----\nAB\nCD\n-----END PUBLIC KEY-----\n",
			"pk".into(),
		);
		assert_eq!(dkim.name, "reloop._domainkey");
		assert_eq!(dkim.fqdn, "reloop._domainkey.example.com");
		assert_eq!(dkim.value, "v=DKIM1; k=rsa; p=ABCD");
		let cname = generate_tracking_cname_record(&config, "link.send", "example.com");
		assert_eq!(
			(
				cname.name.as_str(),
				cname.fqdn.as_str(),
				cname.value.as_str()
			),
			("link.send", "link.send.example.com", "link.reloop.sh")
		);
	}
}
