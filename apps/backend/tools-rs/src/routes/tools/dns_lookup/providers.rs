//! `dns-providers.ts`: which DNS host serves a zone, from its NS names.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
	ManagedDns,
	Cloud,
	Registrar,
	Cdn,
	Hosting,
}

impl ProviderCategory {
	/// `category.replace("_", " ")`.
	pub fn label(self) -> &'static str {
		match self {
			Self::ManagedDns => "managed dns",
			Self::Cloud => "cloud",
			Self::Registrar => "registrar",
			Self::Cdn => "cdn",
			Self::Hosting => "hosting",
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DnsProviderInfo {
	pub id: String,
	pub name: String,
	pub website: String,
	pub category: ProviderCategory,
	pub description: String,
}

/// How one TS pattern matched a cleaned nameserver.
enum Pattern {
	/// `/<suffix>$/i`
	Suffix(&'static str),
	/// `/route53/i`
	Contains(&'static str),
	/// `/awsdns-\d+\.(?:com|net|org|co\.uk)$/i`
	AwsDns,
}

impl Pattern {
	fn matches(&self, ns: &str) -> bool {
		match self {
			Self::Suffix(suffix) => ns.ends_with(suffix),
			Self::Contains(needle) => ns.contains(needle),
			Self::AwsDns => ["com", "net", "org", "co.uk"].iter().any(|tld| {
				let Some(head) = ns.strip_suffix(tld).and_then(|h| h.strip_suffix('.')) else {
					return false;
				};
				let digits = head.len() - head.trim_end_matches(|c: char| c.is_ascii_digit()).len();
				digits > 0 && head[..head.len() - digits].ends_with("awsdns-")
			}),
		}
	}
}

struct Provider {
	id: &'static str,
	name: &'static str,
	website: &'static str,
	category: ProviderCategory,
	description: &'static str,
	patterns: &'static [Pattern],
}

use Pattern::*;
use ProviderCategory::*;

static PROVIDERS: &[Provider] = &[
	Provider {
		id: "cloudflare",
		name: "Cloudflare",
		website: "https://www.cloudflare.com",
		category: Cdn,
		description: "Global cloud network and authoritative DNS provider with built-in proxy and DDoS protection.",
		patterns: &[Suffix("cloudflare.com"), Suffix("cloudflare.net")],
	},
	Provider {
		id: "aws-route53",
		name: "AWS Route 53",
		website: "https://aws.amazon.com/route53/",
		category: Cloud,
		description: "Amazon Web Services scalable authoritative cloud Domain Name System (DNS) web service.",
		patterns: &[AwsDns, Contains("route53")],
	},
	Provider {
		id: "google-cloud-dns",
		name: "Google Cloud DNS",
		website: "https://cloud.google.com/dns",
		category: Cloud,
		description: "Scalable, reliable, and managed authoritative Domain Name System (DNS) service running on Google’s infrastructure.",
		patterns: &[
			Suffix("googledomains.com"),
			Suffix("google.com"),
			Suffix("dns.google"),
		],
	},
	Provider {
		id: "azure-dns",
		name: "Microsoft Azure DNS",
		website: "https://azure.microsoft.com/services/dns/",
		category: Cloud,
		description: "Host your DNS domains in Microsoft Azure for name resolution using Azure infrastructure.",
		patterns: &[
			Suffix("azure-dns.com"),
			Suffix("azure-dns.net"),
			Suffix("azure-dns.org"),
			Suffix("azure-dns.info"),
		],
	},
	Provider {
		id: "godaddy",
		name: "GoDaddy",
		website: "https://www.godaddy.com",
		category: Registrar,
		description: "Domain registrar and hosting company providing standard and premium DNS services.",
		patterns: &[Suffix("domaincontrol.com"), Suffix("godaddy.com")],
	},
	Provider {
		id: "namecheap",
		name: "Namecheap",
		website: "https://www.namecheap.com",
		category: Registrar,
		description: "Domain name registrar and web hosting company providing FreeDNS and BasicDNS.",
		patterns: &[
			Suffix("registrar-servers.com"),
			Suffix("namecheaphosting.com"),
		],
	},
	Provider {
		id: "vercel",
		name: "Vercel DNS",
		website: "https://vercel.com",
		category: ManagedDns,
		description: "Global edge network DNS managed automatically by Vercel for frontend deployments.",
		patterns: &[Suffix("vercel-dns.com"), Suffix("zeit.world")],
	},
	Provider {
		id: "netlify",
		name: "Netlify DNS",
		website: "https://www.netlify.com",
		category: ManagedDns,
		description: "Premium managed DNS service powered by NS1 for Netlify hosting and applications.",
		patterns: &[Suffix("netlify.com")],
	},
	Provider {
		id: "digitalocean",
		name: "DigitalOcean",
		website: "https://www.digitalocean.com",
		category: Cloud,
		description: "Cloud infrastructure provider offering free Anycast DNS management for droplets and domains.",
		patterns: &[Suffix("digitalocean.com")],
	},
	Provider {
		id: "hetzner",
		name: "Hetzner",
		website: "https://www.hetzner.com",
		category: Hosting,
		description: "European cloud and dedicated server host with Anycast DNS console management.",
		patterns: &[
			Suffix("hetzner.com"),
			Suffix("hetzner.de"),
			Suffix("your-server.de"),
		],
	},
	Provider {
		id: "ovh",
		name: "OVHcloud",
		website: "https://www.ovhcloud.com",
		category: Cloud,
		description: "Global cloud and hosting provider offering Anycast DNS and domain management.",
		patterns: &[Suffix("ovh.net"), Suffix("ovhcloud.com")],
	},
	Provider {
		id: "hostinger",
		name: "Hostinger",
		website: "https://www.hostinger.com",
		category: Hosting,
		description: "Web hosting and domain registration platform with custom DNS management.",
		patterns: &[
			Suffix("dns-parking.com"),
			Suffix("hostinger.com"),
			Suffix("hostinger.in"),
		],
	},
	Provider {
		id: "squarespace",
		name: "Squarespace Domains",
		website: "https://www.squarespace.com",
		category: Registrar,
		description: "Domain registrar and website builder (formerly Google Domains registrar migration).",
		patterns: &[Suffix("squarespacedns.com")],
	},
	Provider {
		id: "dnsimple",
		name: "DNSimple",
		website: "https://dnsimple.com",
		category: ManagedDns,
		description: "Dedicated developer-friendly DNS management and domain automation platform.",
		patterns: &[Suffix("dnsimple.com")],
	},
	Provider {
		id: "ns1",
		name: "NS1 (IBM)",
		website: "https://ns1.com",
		category: ManagedDns,
		description: "Next-generation intelligent DNS and traffic steering platform.",
		patterns: &[Suffix("nsone.net"), Suffix("ns1.com")],
	},
	Provider {
		id: "porkbun",
		name: "Porkbun",
		website: "https://porkbun.com",
		category: Registrar,
		description: "Independent domain registrar with free DNS management and URL forwarding.",
		patterns: &[Suffix("porkbun.com")],
	},
];

/// `detectDnsProvider`: the first provider any nameserver (in order) matches.
pub fn detect_dns_provider(nameservers: &[String]) -> Option<DnsProviderInfo> {
	for ns in nameservers {
		let lower = ns.to_lowercase();
		let clean = super::super::auth_checker::js::trim(&lower);
		let clean = clean.strip_suffix('.').unwrap_or(clean);
		if let Some(provider) = PROVIDERS
			.iter()
			.find(|p| p.patterns.iter().any(|pattern| pattern.matches(clean)))
		{
			return Some(DnsProviderInfo {
				id: provider.id.into(),
				name: provider.name.into(),
				website: provider.website.into(),
				category: provider.category,
				description: provider.description.into(),
			});
		}
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	fn id(nameservers: &[&str]) -> Option<String> {
		let list: Vec<String> = nameservers.iter().map(|s| s.to_string()).collect();
		detect_dns_provider(&list).map(|p| p.id)
	}

	/// `dns-lookup.test.ts` "DNS Provider Detector".
	#[test]
	fn detects_providers_like_ts() {
		assert_eq!(
			id(&["ns1.cloudflare.com", "ns2.cloudflare.com"]).as_deref(),
			Some("cloudflare")
		);
		assert_eq!(
			id(&["ns-123.awsdns-45.org", "ns-678.awsdns-12.com"]).as_deref(),
			Some("aws-route53")
		);
		assert_eq!(
			id(&["ns-cloud-a1.googledomains.com"]).as_deref(),
			Some("google-cloud-dns")
		);
		assert_eq!(id(&["custom.internal-ns.local"]), None);
		assert_eq!(id(&[]), None);
		assert_eq!(
			id(&["NS-1.AWSDNS-01.CO.UK."]).as_deref(),
			Some("aws-route53")
		);
		assert_eq!(id(&["ns.awsdns-.com"]), None);
		assert_eq!(id(&["x.route53.example"]).as_deref(), Some("aws-route53"));
		assert_eq!(
			id(&["unknown.net", "a.ns.porkbun.com"]).as_deref(),
			Some("porkbun")
		);
	}
}
