//! Steps 5b/5c: rewrite links to tracking redirects and add the open pixel
//! (`steps/step-5b-inject-tracking.ts` on `TRACKING_BASE_URL`,
//! `steps/step-5c-inject-custom-tracking.ts` on the domain's own tracking
//! host). 5b's blocked-host check uses `guards::outbound::extract_hostname`.
//!
//! The TS link pattern `/(<a\s[^>]*href=)(["'])([^"']+)\2/gi` has a
//! backreference, so [`next_link`] walks it by hand with the same
//! backtracking result: the leftmost `<a` + whitespace whose tag (up to the
//! first `>`) has an `href=` (the last one that works, as the greedy
//! `[^>]*` picks) followed by a quoted value closed by the same quote.

use std::sync::LazyLock;

use regex::{NoExpand, Regex};
use serde_json::Value;

use crate::{
	config::Config,
	guards::outbound::extract_hostname,
	js::{is_js_whitespace, js_trim},
	tracking::token::{
		TrackingPayload, decode_base64url_lenient, decode_tracking_token, encode_tracking_token,
		truthy,
	},
};

/// Shortener / blocked-domain guard (mirrors outbound-guard.ts), read once
/// like the TS module-level set: never issue a redirect to a known phishing
/// shortener.
static BLOCKED_TRACKING_HOSTNAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
	let mut hosts: Vec<String> = [
		"lix.li",
		"clck.ru",
		"vk.cc",
		"bit.ly",
		"tinyurl.com",
		"t.co",
		"goo.gl",
		"ow.ly",
		"is.gd",
		"buff.ly",
		"rb.gy",
		"cutt.ly",
		"short.io",
		"tiny.cc",
		"t2m.io",
		"shorte.st",
		"adf.ly",
		"t.me",
		"telegram.me",
	]
	.into_iter()
	.map(str::to_string)
	.collect();
	hosts.extend(
		std::env::var("BLOCKED_DOMAINS")
			.unwrap_or_default()
			.split(',')
			.map(|d| js_trim(d).to_lowercase())
			.filter(|d| !d.is_empty()),
	);
	hosts
});

fn is_blocked_tracking_url(url: &str) -> bool {
	let host = extract_hostname(url);
	!host.is_empty() && BLOCKED_TRACKING_HOSTNAMES.contains(&host)
}

/// `/\/redirect\/([^/?#"]+)/`.
static REDIRECT_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"/redirect/([^/?#"]+)"#).expect("valid redirect regex"));
/// `/&amp;/gi`.
static AMP_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)&amp;").expect("valid amp regex"));
/// `/href=["'][^"']*["']/gi`.
static HREF_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"(?i)href=["'][^"']*["']"#).expect("valid href regex"));

/// One match of the link pattern.
struct LinkMatch {
	start: usize,
	end: usize,
	/// End of `(<a\s[^>]*href=)`.
	prefix_end: usize,
	quote: char,
	/// `([^"']+)`.
	url_start: usize,
	url_end: usize,
}

fn starts_with_ignore_ascii_case(haystack: &str, at: usize, needle: &str) -> bool {
	haystack
		.as_bytes()
		.get(at..at + needle.len())
		.is_some_and(|b| b.eq_ignore_ascii_case(needle.as_bytes()))
}

/// The next match of `/(<a\s[^>]*href=)(["'])([^"']+)\2/i` at or after
/// `from`.
fn next_link(html: &str, from: usize) -> Option<LinkMatch> {
	let bytes = html.as_bytes();
	let mut i = from;
	while i + 2 <= bytes.len() {
		let offset = html[i..].find('<')?;
		let start = i + offset;
		i = start + 1;
		if !starts_with_ignore_ascii_case(html, start, "<a") {
			continue;
		}
		let Some(space) = html[start + 2..].chars().next() else {
			continue;
		};
		if !is_js_whitespace(space) {
			continue;
		}
		let span_start = start + 2 + space.len_utf8();
		let span_end = html[span_start..]
			.find('>')
			.map_or(html.len(), |p| span_start + p);
		// `[^>]*` is greedy: the last `href=` that completes the match wins.
		let tag = &html[span_start..span_end];
		let lower = tag.to_ascii_lowercase();
		let candidates: Vec<usize> = lower
			.match_indices("href=")
			.map(|(p, _)| span_start + p)
			.collect();
		for &href in candidates.iter().rev() {
			let quote_at = href + 5;
			let Some(quote) = html[quote_at..].chars().next() else {
				continue;
			};
			if quote != '"' && quote != '\'' {
				continue;
			}
			let url_start = quote_at + 1;
			let Some(close) = html[url_start..].find(['"', '\'']) else {
				continue;
			};
			let url_end = url_start + close;
			if close == 0 || !html[url_end..].starts_with(quote) {
				continue;
			}
			return Some(LinkMatch {
				start,
				end: url_end + 1,
				prefix_end: quote_at,
				quote,
				url_start,
				url_end,
			});
		}
	}
	None
}

/// `html.replace(linkPattern, replacer)`.
fn replace_links(html: &str, mut replacer: impl FnMut(&str, &str, char, &str) -> String) -> String {
	let mut out = String::with_capacity(html.len());
	let mut last = 0;
	while let Some(m) = next_link(html, last) {
		out.push_str(&html[last..m.start]);
		out.push_str(&replacer(
			&html[m.start..m.end],
			&html[m.start..m.prefix_end],
			m.quote,
			&html[m.url_start..m.url_end],
		));
		last = m.end;
	}
	out.push_str(&html[last..]);
	out
}

/// The real destination of an already-rewritten link: the signed token's
/// URL, else (fallback) the unverified token's `url`. `None` keeps the
/// link as it was.
fn unwrap_redirect(existing_token: &str, secret: &str) -> Option<String> {
	if let Some(url) = decode_tracking_token(existing_token, secret).and_then(|p| p.url) {
		return Some(url);
	}
	// Fallback: decode without signature verification.
	let json = decode_base64url_lenient(existing_token);
	let obj: Value = serde_json::from_str(&String::from_utf8_lossy(&json)).ok()?;
	match &obj {
		Value::Object(map) => map
			.get("url")
			.filter(|url| truthy(url))
			.map(reloop_send::template_vars::js_string),
		_ => None,
	}
}

/// `rewriteLinks`: every http(s) `href` in an `<a>` becomes a tracking
/// redirect. Skips mailto:, tel:, #anchors; unwraps already-rewritten
/// URLs. With `block_shorteners` (5b), a link to a known phishing shortener
/// or blocked domain loses its destination instead.
fn rewrite_links(
	config: &Config,
	html: &str,
	email_log_id: &str,
	base_url: &str,
	block_shorteners: bool,
) -> String {
	replace_links(html, |matched, prefix, quote, original_url| {
		// Skip non-http links.
		if !original_url.starts_with("http://") && !original_url.starts_with("https://") {
			return matched.to_string();
		}

		// Decode HTML entities: href attributes encode & as &amp;.
		let mut clean_url = AMP_RE.replace_all(original_url, "&").into_owned();

		// Already a redirect URL: unwrap to get the real destination.
		let existing = REDIRECT_RE.captures(&clean_url).map(|c| c[1].to_string());
		if let Some(existing_token) = existing {
			match unwrap_redirect(&existing_token, &config.tracking_secret) {
				Some(url) => clean_url = url,
				None => return matched.to_string(),
			}
		}

		// Security: never issue a Reloop redirect to a blocked domain (the
		// lix.li / clck.ru phishing-relay attack). Strip the destination;
		// the link text stays.
		if block_shorteners && is_blocked_tracking_url(&clean_url) {
			tracing::warn!(
				url = %clean_url,
				email_log_id,
				"Blocked phishing/shortener URL removed from tracking injection"
			);
			return HREF_RE
				.replace_all(matched, NoExpand("href=\"#blocked-url\""))
				.into_owned();
		}

		let token = encode_tracking_token(
			&TrackingPayload {
				id: email_log_id.to_string(),
				url: Some(clean_url),
				no_track: false,
			},
			&config.tracking_secret,
		);
		format!("{prefix}{quote}{base_url}/redirect/{token}{quote}")
	})
}

/// `injectOpenPixel`: a 1×1 transparent pixel before the last `</body>`,
/// or at the end.
fn inject_open_pixel(config: &Config, html: &str, email_log_id: &str, base_url: &str) -> String {
	let token = encode_tracking_token(
		&TrackingPayload {
			id: email_log_id.to_string(),
			url: None,
			no_track: false,
		},
		&config.tracking_secret,
	);
	let pixel_url = format!("{base_url}/api/mail/v1/track/open/{token}");
	let pixel = format!(
		"<img src=\"{pixel_url}\" width=\"1\" height=\"1\" alt=\"\" style=\"display:none;border:0;\" />"
	);
	match html.rfind("</body>") {
		Some(at) => format!("{}{pixel}{}", &html[..at], &html[at..]),
		None => format!("{html}{pixel}"),
	}
}

/// `injectTracking_step5b`.
pub fn inject_tracking_step5b(
	config: &Config,
	html: Option<&str>,
	email_log_id: &str,
	click_tracking: bool,
	open_tracking: bool,
) -> Option<String> {
	let html = html?;
	if html.is_empty() {
		return Some(String::new());
	}

	// Click/open entrypoints live on the links app (link.reloop.sh), which
	// proxies to the mail API. Not BASE_URL: it has no /redirect route.
	let base_url = config
		.tracking_base_url
		.strip_suffix('/')
		.unwrap_or(&config.tracking_base_url);
	let mut result = html.to_string();

	// With click tracking off, links keep their original destination.
	if click_tracking {
		result = rewrite_links(config, &result, email_log_id, base_url, true);
	}
	if open_tracking {
		result = inject_open_pixel(config, &result, email_log_id, base_url);
	}
	Some(result)
}

/// `injectCustomTracking_step5c`. `tracking_domain` is
/// `<trackingSubdomain>.<domain>`.
pub fn inject_custom_tracking_step5c(
	config: &Config,
	html: Option<&str>,
	email_log_id: &str,
	click_tracking: bool,
	open_tracking: bool,
	tracking_domain: &str,
) -> Option<String> {
	let html = html?;
	if html.is_empty() || tracking_domain.is_empty() {
		return Some(html.to_string());
	}

	let protocol = if config.base_url.starts_with("https://") {
		"https://"
	} else {
		"http://"
	};
	let base_url = format!("{protocol}{tracking_domain}");
	let mut result = html.to_string();

	if click_tracking {
		result = rewrite_links(config, &result, email_log_id, &base_url, false);
	}
	if open_tracking {
		result = inject_open_pixel(config, &result, email_log_id, &base_url);
	}
	Some(result)
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::config::test_config;

	const HTML: &str =
		r#"<html><body><a href="https://example.com/a?x=1&amp;y=2">Read</a></body></html>"#;

	// ─── Ported from test/inject-tracking.test.ts ────────────────────────

	#[test]
	fn keeps_original_links_when_click_and_open_tracking_are_off() {
		let config = test_config();
		assert_eq!(
			inject_tracking_step5b(&config, Some(HTML), "log_1", false, false).as_deref(),
			Some(HTML)
		);
	}

	#[test]
	fn keeps_original_links_when_only_open_tracking_is_on() {
		let config = test_config();
		for out in [
			inject_tracking_step5b(&config, Some(HTML), "log_1", false, true).unwrap(),
			inject_custom_tracking_step5c(
				&config,
				Some(HTML),
				"log_1",
				false,
				true,
				"link.example.com",
			)
			.unwrap(),
		] {
			assert!(out.contains(r#"href="https://example.com/a?x=1&amp;y=2""#));
			assert!(!out.contains("/redirect/"));
			assert!(out.contains("/track/open/"));
		}
	}

	#[test]
	fn wraps_links_when_click_tracking_is_on() {
		let config = test_config();
		let out = inject_tracking_step5b(&config, Some(HTML), "log_1", true, false).unwrap();
		assert!(out.contains("/redirect/"));
		assert!(!out.contains(r#"href="https://example.com/a"#));
	}

	// ─── Behaviour checked against the TS ────────────────────────────────

	fn redirect_token(out: &str) -> String {
		let start = out.find("/redirect/").unwrap() + "/redirect/".len();
		out[start..].split(['"', '\'']).next().unwrap().to_string()
	}

	#[test]
	fn rewrites_to_a_signed_token_with_decoded_entities() {
		let config = test_config();
		let out = inject_tracking_step5b(&config, Some(HTML), "log_1", true, true).unwrap();
		let payload =
			decode_tracking_token(&redirect_token(&out), &config.tracking_secret).unwrap();
		assert_eq!(
			payload.url.as_deref(),
			Some("https://example.com/a?x=1&y=2")
		);
		assert_eq!(payload.id, "log_1");
		let base = config.tracking_base_url.trim_end_matches('/');
		assert!(out.contains(&format!("href=\"{base}/redirect/")));
		// The pixel goes right before </body>.
		assert!(out.contains("display:none;border:0;\" /></body></html>"));
	}

	#[test]
	fn skips_non_http_links_and_unwraps_existing_redirects() {
		let config = test_config();
		let html =
			r##"<a href="mailto:a@b.c">m</a><A HREF='#top'>t</A><a class="x" href='tel:1'>p</a>"##;
		assert_eq!(
			inject_tracking_step5b(&config, Some(html), "log_1", true, false).as_deref(),
			Some(html)
		);

		let first = inject_tracking_step5b(&config, Some(HTML), "log_1", true, false).unwrap();
		let second = inject_tracking_step5b(&config, Some(&first), "log_2", true, false).unwrap();
		let payload =
			decode_tracking_token(&redirect_token(&second), &config.tracking_secret).unwrap();
		assert_eq!(payload.id, "log_2");
		assert_eq!(
			payload.url.as_deref(),
			Some("https://example.com/a?x=1&y=2")
		);

		// A redirect link whose token has no URL is left alone.
		let bare = r#"<a href="https://l.test/redirect/abc">x</a>"#;
		assert_eq!(
			inject_tracking_step5b(&config, Some(bare), "log_1", true, false).as_deref(),
			Some(bare)
		);
	}

	#[test]
	fn blocks_shorteners_in_5b_only() {
		let config = test_config();
		let html = r#"<a data-href="x" href="https://www.bit.ly/abc">go</a>"#;
		assert_eq!(
			inject_tracking_step5b(&config, Some(html), "log_1", true, false).as_deref(),
			Some(r##"<a data-href="#blocked-url" href="#blocked-url">go</a>"##)
		);
		let out =
			inject_custom_tracking_step5c(&config, Some(html), "log_1", true, false, "t.acme.com")
				.unwrap();
		assert!(out.contains("http"), "{out}");
		assert!(out.contains("://t.acme.com/redirect/"), "{out}");
	}

	#[test]
	fn link_pattern_backtracks_like_the_js_regex() {
		// The closing quote must match the opening one; the greedy `[^>]*`
		// takes the last workable href in the tag.
		let html = r#"<a  title='x' href="https://a.test/1'">a</a><a href=https://b.test>b</a>"#;
		let out = inject_tracking_step5b(&test_config(), Some(html), "log_1", true, false).unwrap();
		assert_eq!(out, html);
		let two = r#"<a href="https://a.test/" href="https://b.test/">x</a>"#;
		let out = inject_tracking_step5b(&test_config(), Some(two), "log_1", true, false).unwrap();
		assert!(
			out.starts_with(r#"<a href="https://a.test/" href=""#),
			"{out}"
		);
	}

	#[test]
	fn empty_and_missing_html_are_returned_as_is() {
		let config = test_config();
		assert_eq!(inject_tracking_step5b(&config, None, "l", true, true), None);
		assert_eq!(
			inject_tracking_step5b(&config, Some(""), "l", true, true).as_deref(),
			Some("")
		);
		assert_eq!(
			inject_custom_tracking_step5c(&config, Some("<p>x</p>"), "l", true, true, "")
				.as_deref(),
			Some("<p>x</p>")
		);
		let out = inject_tracking_step5b(&config, Some("<p>x</p>"), "l", false, true).unwrap();
		assert!(out.starts_with("<p>x</p><img src="));
	}

	/// Outputs of the TS steps for the same inputs (`inject_cases.jsonl`:
	/// `[html, step5b, step5c]`, generated with Bun from the TS sources,
	/// `TRACKING_BASE_URL`/`BASE_URL` `https://local.reloop.sh`, default
	/// secret, tracking domain `t.acme.com`, both trackings on).
	#[test]
	fn matches_the_ts_output_byte_for_byte() {
		let config = test_config();
		for line in include_str!("inject_cases.jsonl").lines() {
			let [html, step5b, step5c]: [String; 3] = serde_json::from_str(line).unwrap();
			assert_eq!(
				inject_tracking_step5b(&config, Some(&html), "log_1", true, true).as_deref(),
				Some(step5b.as_str()),
				"5b {html}"
			);
			assert_eq!(
				inject_custom_tracking_step5c(
					&config,
					Some(&html),
					"log_1",
					true,
					true,
					"t.acme.com"
				)
				.as_deref(),
				Some(step5c.as_str()),
				"5c {html}"
			);
		}
	}
}
