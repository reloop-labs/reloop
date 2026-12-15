//! A port of `src/lib/reserved-domains.ts`: domains customers can never
//! add. Reloop's own sender domain and, on the hosted platform,
//! HOST_DOMAIN. Subdomains count too, so `smtp.reloop.sh` is as reserved as
//! `reloop.sh`. Self-hosters may send from their own HOST_DOMAIN, so it is
//! only reserved on the hosted platform.

use reloop_service::billing::is_self_hosted;

use crate::config::Config;

/// `input.trim().toLowerCase().replace(/\.$/, "")`.
fn clean(input: &str) -> String {
	let lower = input.trim().to_lowercase();
	lower.strip_suffix('.').map(str::to_string).unwrap_or(lower)
}

fn reserved_roots(config: &Config, self_hosted: bool) -> Vec<String> {
	[
		config.reloop_sender_domain.as_str(),
		if self_hosted {
			""
		} else {
			config.host_domain.as_str()
		},
	]
	.into_iter()
	.map(clean)
	.filter(|d| !d.is_empty())
	.collect()
}

/// `isReservedDomain`.
pub fn is_reserved_domain(config: &Config, input: &str) -> bool {
	is_reserved_domain_with(config, input, is_self_hosted())
}

/// [`is_reserved_domain`] with `SELF_HOSTED` given, for tests.
pub fn is_reserved_domain_with(config: &Config, input: &str, self_hosted: bool) -> bool {
	let name = clean(input);
	reserved_roots(config, self_hosted)
		.iter()
		.any(|root| name == *root || name.ends_with(&format!(".{root}")))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `reserved-domains.test.ts`.
	#[test]
	fn reserves_the_platform_host_domain_and_its_subdomains() {
		let config = Config::for_tests();
		let reserved = |d: &str| is_reserved_domain_with(&config, d, false);
		assert!(reserved("reloop.sh"));
		assert!(reserved("RELOOP.SH."));
		assert!(reserved("smtp.reloop.sh"));
		assert!(reserved("a.b.reloop.sh"));
		assert!(!reserved("notreloop.sh"));
		assert!(!reserved("reloop.sh.example.com"));
		assert!(!reserved("example.com"));
	}

	#[test]
	fn self_hosted_only_reserves_the_sender_domain() {
		let mut config = Config::for_tests();
		assert!(!is_reserved_domain_with(&config, "reloop.sh", true));
		config.reloop_sender_domain = "Mail.Example.org.".into();
		assert!(is_reserved_domain_with(&config, "x.mail.example.org", true));
	}
}
