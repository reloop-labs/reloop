//! Per-recipient unsubscribe links and headers (`lib/campaign/unsubscribe.ts`).
//! Token signing, URL builders, the mailto fallback and the tracking-domain
//! resolver are shared with mail and workflow in
//! [`reloop_service::unsubscribe`] (byte-identical to `@reloop/db/unsubscribe`);
//! this module adds what only campaigns do: `List-Id` and the footer.

pub use reloop_service::unsubscribe::{
	extract_sender_domain, list_unsubscribe_headers, mailto_unsubscribe_url,
	one_click_unsubscribe_url, resolve_unsubscribe_base, sign_preferences_token, tracking_protocol,
	unsubscribe_page_url,
};

/// `campaignListHeaders`: RFC 2369 / 8058 headers plus `List-Id`.
pub fn campaign_list_headers(
	one_click_url: Option<&str>,
	from: &str,
	reply_to: Option<&str>,
	campaign_id: &str,
) -> Vec<(&'static str, String)> {
	let mut headers = list_unsubscribe_headers(one_click_url, from, reply_to);
	if let Some(domain) = extract_sender_domain(from)
		&& !campaign_id.is_empty()
	{
		headers.push(("List-Id", format!("<{campaign_id}.campaigns.{domain}>")));
	}
	headers
}

/// `hasUnsubscribeContent`.
pub fn has_unsubscribe_content(html: &str) -> bool {
	let lower = html.to_lowercase();
	[
		"unsubscribe",
		"unsubscribe_url",
		"data-unsubscribe-link",
		"/preferences/",
	]
	.iter()
	.any(|needle| lower.contains(needle))
}

/// `buildUnsubscribeFooter`. The URL is attribute-escaped (TS inserted it
/// raw; for the URLs we build the output is identical).
pub fn build_unsubscribe_footer(unsubscribe_url: &str) -> String {
	let href = super::interpolate::escape_html(unsubscribe_url);
	format!(
		"<div style=\"margin-top:24px;padding-top:16px;border-top:1px solid #e5e7eb;\
font-size:12px;line-height:1.6;color:#6b7280;text-align:center;\">\
<p style=\"margin:0 0 8px 0;\">You received this email because you subscribed. \
<a href=\"{href}\" data-unsubscribe-link=\"true\" \
style=\"color:#6b7280;text-decoration:underline;\">Unsubscribe</a> \
to stop receiving these emails.</p></div>"
	)
}

/// `appendUnsubscribeFooter`: only when the content has no unsubscribe
/// affordance of its own; before the last `</body>` when there is one.
pub fn append_unsubscribe_footer(html: &str, unsubscribe_url: &str) -> String {
	if html.is_empty() || has_unsubscribe_content(html) {
		return html.to_string();
	}
	let footer = build_unsubscribe_footer(unsubscribe_url);
	match html.rfind("</body>") {
		Some(at) => format!("{}{footer}{}", &html[..at], &html[at..]),
		None => format!("{html}{footer}"),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn list_headers() {
		let h = campaign_list_headers(
			Some("https://link.example.com/api/contacts/v1/preferences/one-click/tok"),
			"News <news@acme.com>",
			None,
			"cmp_123",
		);
		assert_eq!(
			h,
			vec![
				(
					"List-Unsubscribe",
					"<https://link.example.com/api/contacts/v1/preferences/one-click/tok>, <mailto:news@acme.com?subject=unsubscribe>".to_string()
				),
				(
					"List-Unsubscribe-Post",
					"List-Unsubscribe=One-Click".to_string()
				),
				("List-Id", "<cmp_123.campaigns.acme.com>".to_string()),
			]
		);
		let h = campaign_list_headers(
			Some("https://x/u"),
			"news@acme.com",
			Some("unsub@acme.com"),
			"cmp_1",
		);
		assert!(
			h[0].1
				.contains("<mailto:unsub@acme.com?subject=unsubscribe>")
		);
	}

	#[test]
	fn footer() {
		assert!(has_unsubscribe_content("<a href=\"x\">Unsubscribe</a>"));
		assert!(has_unsubscribe_content("{{{unsubscribe_url}}}"));
		assert!(!has_unsubscribe_content("<p>Hello</p>"));

		let url = "https://example.com/preferences/unsubscribe/tok";
		let out = append_unsubscribe_footer("<p>Hello</p>", url);
		assert!(out.contains(&format!("<a href=\"{url}\" data-unsubscribe-link=\"true\"")));
		assert!(out.contains(">Unsubscribe</a>"));
		let untouched = "<p>Hello <a href=\"x\">unsubscribe here</a></p>";
		assert_eq!(append_unsubscribe_footer(untouched, url), untouched);
		let out = append_unsubscribe_footer("<html><body><p>Hi</p></body></html>", "https://e/u");
		assert!(out.find("Unsubscribe").unwrap() < out.find("</body>").unwrap());
		assert_eq!(append_unsubscribe_footer("", url), "");
	}
}
