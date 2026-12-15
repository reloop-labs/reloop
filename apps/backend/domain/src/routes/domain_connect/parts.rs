//! A port of `utils/domain-connect-parts.ts` (group `verify`).

/// Domain Connect's `domain` and `host` parts of a full domain name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainConnectParts {
	pub domain: String,
	pub host: String,
}

/// `getDomainConnectParts`: split a full domain into Domain Connect's
/// required parts.
///
/// - `send.example.com` → `{ domain: "example.com", host: "send" }`
/// - `mail.send.example.com` → `{ domain: "example.com", host: "mail.send" }`
/// - `example.com` → `{ domain: "example.com", host: "" }`
pub fn get_domain_connect_parts(full_domain: &str) -> DomainConnectParts {
	let parts: Vec<&str> = full_domain.split('.').collect();
	if parts.len() >= 3 {
		let split = parts.len() - 2;
		return DomainConnectParts {
			domain: parts[split..].join("."),
			host: parts[..split].join("."),
		};
	}
	DomainConnectParts {
		domain: full_domain.to_string(),
		host: String::new(),
	}
}

/// `test/domain-connect-parts.test.ts`.
#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn splits_a_3_part_subdomain() {
		let result = get_domain_connect_parts("send.example.com");
		assert_eq!(result.domain, "example.com");
		assert_eq!(result.host, "send");
	}

	#[test]
	fn splits_a_4_part_subdomain() {
		let result = get_domain_connect_parts("mail.send.example.com");
		assert_eq!(result.domain, "example.com");
		assert_eq!(result.host, "mail.send");
	}

	#[test]
	fn empty_host_for_apex_domains() {
		let result = get_domain_connect_parts("example.com");
		assert_eq!(result.domain, "example.com");
		assert_eq!(result.host, "");
	}

	#[test]
	fn single_word_inputs_fall_back() {
		let result = get_domain_connect_parts("localhost");
		assert_eq!(result.domain, "localhost");
		assert_eq!(result.host, "");
	}
}
