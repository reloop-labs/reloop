//! A port of `src/utils/domain-formatter.ts`.

fn labels(domain: &str) -> Vec<&str> {
	domain.split('.').collect()
}

/// `getDomainSubString`: everything but the last two labels, or `@`.
pub fn get_domain_sub_string(domain: &str) -> String {
	let parts = labels(domain);
	if parts.len() >= 3 {
		return parts[..parts.len() - 2].join(".");
	}
	"@".to_string()
}

/// `getCustomReturnPathSubString`.
pub fn get_custom_return_path_sub_string(domain: &str, custom_path: &str) -> String {
	let parts = labels(domain);
	if parts.len() >= 3 {
		return format!("{custom_path}.{}", parts[..parts.len() - 2].join("."));
	}
	custom_path.to_string()
}

/// `getDomainHost`: the last two labels.
pub fn get_domain_host(domain: &str) -> String {
	let parts = labels(domain);
	if parts.len() >= 3 {
		return parts[parts.len() - 2..].join(".");
	}
	domain.to_string()
}

/// `getReceivingMxName`: DNS "Name" for the receiving MX so mail to
/// `user@{domain}` is delivered. Apex domains use `@`; subdomain products
/// (e.g. mail.example.com) use the relative host label (mail).
pub fn get_receiving_mx_name(domain: &str) -> String {
	if labels(domain).len() >= 3 {
		return get_domain_sub_string(domain);
	}
	"@".to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn formats_like_typescript() {
		assert_eq!(get_receiving_mx_name("example.com"), "@");
		assert_eq!(get_receiving_mx_name("mail.example.com"), "mail");
		assert_eq!(get_domain_host("example.com"), "example.com");
		assert_eq!(get_domain_host("a.b.example.co.uk"), "co.uk");
		assert_eq!(get_domain_sub_string("example.com"), "@");
		assert_eq!(get_domain_sub_string("a.b.example.com"), "a.b");
		assert_eq!(
			get_custom_return_path_sub_string("send.example.com", "link"),
			"link.send"
		);
		assert_eq!(
			get_custom_return_path_sub_string("example.com", "link"),
			"link"
		);
	}
}
