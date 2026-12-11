//! Links that arrive in a payload (`inviteLink`, `downloadUrl`) end up in an
//! `href` of platform mail. Anyone who can publish on NATS could otherwise
//! put a phishing link in a mail from our domain, so a link must be on the
//! site's own origin (`BASE_URL`): same scheme, host and port.

/// `scheme://host[:port]` of an absolute http(s) URL, lowercase; `None` for
/// anything else, including URLs with credentials or control characters.
pub fn origin_of(url: &str) -> Option<String> {
	let url = url.trim();
	if url
		.chars()
		.any(|c| c.is_control() || c.is_whitespace() || c == '\\')
	{
		return None;
	}
	let (scheme, rest) = url.split_once("://")?;
	let scheme = scheme.to_ascii_lowercase();
	if !matches!(scheme.as_str(), "http" | "https") {
		return None;
	}
	let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
	if authority.is_empty() || authority.contains('@') {
		return None;
	}
	Some(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

/// Whether `link` may be placed in mail: on `base_url`'s origin, and https
/// unless the site itself is served over plain http (local development).
pub fn is_trusted(link: &str, base_url: &str) -> bool {
	match (origin_of(link), origin_of(base_url)) {
		(Some(link), Some(base)) => link == base,
		_ => false,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_links_on_the_site_origin_are_trusted() {
		let base = "https://reloop.sh";
		for ok in [
			"https://reloop.sh/dashboard/signup?inviteId=abc",
			"https://RELOOP.sh/api/contacts/export/download?token=x",
			"https://reloop.sh",
		] {
			assert!(is_trusted(ok, base), "{ok}");
		}
		for bad in [
			"http://reloop.sh/dashboard",
			"https://reloop.sh.evil.test/x",
			"https://evil.test/https://reloop.sh",
			"https://reloop.sh@evil.test/",
			"https://reloop.sh:8443/x",
			"javascript:alert(1)",
			"//reloop.sh/x",
			"https://reloop.sh/x\r\nBcc: y",
			"https://reloop.sh\\@evil.test",
			"",
		] {
			assert!(!is_trusted(bad, base), "{bad}");
		}
		assert!(is_trusted(
			"http://localhost:3000/x",
			"http://localhost:3000"
		));
	}
}
