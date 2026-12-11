//! `check-links.ts`: links in the HTML anchors and the text, shorteners,
//! plain-HTTP links, anchors whose text names another host, and a HEAD probe
//! of up to five HTTPS links.
//!
//! Probes go only to `https://` on port 443, through the pinned client
//! (public addresses only, no redirects followed, 1.5 s, 64 KB), and report
//! one of three fixed reasons, so the report can't be used to scan ports or
//! read internal error text.

use std::{future::Future, time::Duration};

use futures_util::future::join_all;
use reloop_dns::filter::is_blocked_hostname;
use reloop_webhook_delivery::http::{
	AllowedPorts, ErrorKind, Overflow, PinnedClient, PinnedRequest,
};
use reqwest::{Method, Url};

use super::super::{
	js::{is_ws, slice16, trim},
	mime::ParsedEmail,
	report::{CategoryResult, CheckItem, CheckStatus},
};

const SHORTENERS: &[&str] = &[
	"bit.ly",
	"tinyurl.com",
	"t.co",
	"is.gd",
	"buff.ly",
	"ow.ly",
	"rb.gy",
	"cutt.ly",
];

// Bounds on attacker-supplied mail (UTF-16 units, as in TS).
const MAX_SCAN_CHARS: usize = 512 * 1024;
const MAX_LINKS: usize = 200;
const MAX_TAG_CHARS: usize = 2048;
const MAX_ANCHOR_TEXT_CHARS: usize = 2048;
const MAX_URL_CHARS: usize = 2048;
const MAX_PROBES: usize = 5;
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const PROBE_MAX_BYTES: usize = 64 * 1024;
const PROBE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
	pub url: String,
	pub display_text: Option<String>,
}

/// UTF-16 length of `s`, counting no further than `limit + 1`.
fn len16_capped(s: &str, limit: usize) -> usize {
	let mut units = 0;
	for c in s.chars() {
		units += c.len_utf16();
		if units > limit {
			break;
		}
	}
	units
}

/// `extractHtmlAnchors`: `<a … href="…">text</a>` with forward-only cursors.
fn html_anchors(html: &str) -> Vec<(String, String)> {
	static HREF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
		let ws = super::super::js::WS_CLASS;
		regex::Regex::new(&format!(
			r#"[{ws}](?i-u:href)[{ws}]*=[{ws}]*["']([^"']*)["']"#
		))
		.expect("valid regex")
	});
	static TAGS: std::sync::LazyLock<regex::Regex> =
		std::sync::LazyLock::new(|| regex::Regex::new(r"<[^<>]*>").expect("valid regex"));

	let source = slice16(html, MAX_SCAN_CHARS);
	// ASCII lowercasing keeps byte offsets aligned with `source`.
	let lower = source.to_ascii_lowercase();
	let mut anchors = Vec::new();
	let mut from = 0;
	let mut next_gt: Option<usize> = None;
	// `None`: not searched yet; `Some(None)`: none left.
	let mut next_close: Option<Option<usize>> = None;

	while anchors.len() < MAX_LINKS {
		let Some(found) = lower[from..].find("<a") else {
			break;
		};
		let start = from + found;
		from = start + 2;
		if !lower[start + 2..].chars().next().is_some_and(is_ws) {
			continue;
		}
		if next_gt.is_none_or(|gt| gt < start) {
			next_gt = lower[start..].find('>').map(|at| start + at);
		}
		let Some(tag_end) = next_gt else {
			break;
		};
		if len16_capped(&source[start..tag_end], MAX_TAG_CHARS) > MAX_TAG_CHARS {
			continue;
		}
		let tag = &source[start..tag_end];
		from = tag_end + 1;
		let Some(href) = HREF
			.captures(tag)
			.and_then(|c| c.get(1))
			.map(|m| trim(m.as_str()).to_string())
			.filter(|h| !h.is_empty())
		else {
			continue;
		};
		if let Some(Some(close)) = next_close
			&& close < tag_end
		{
			next_close = None;
		}
		if next_close.is_none() {
			next_close = Some(lower[tag_end..].find("</a>").map(|at| tag_end + at));
		}
		let inner = match next_close {
			Some(Some(close))
				if len16_capped(&source[tag_end..close], MAX_ANCHOR_TEXT_CHARS)
					<= MAX_ANCHOR_TEXT_CHARS =>
			{
				&source[tag_end + 1..close]
			}
			_ => "",
		};
		let text = TAGS.replace_all(inner, "");
		anchors.push((href, trim(&text).to_string()));
	}
	anchors
}

/// `https?://[^\s"'<>]{1,2048}` (case-insensitive), leftmost first.
fn text_urls(text: &str) -> Vec<String> {
	let lower = text.to_ascii_lowercase();
	let mut urls = Vec::new();
	let mut from = 0;
	while let Some(found) = lower[from..].find("http") {
		let start = from + found;
		let scheme = if lower[start..].starts_with("https://") {
			8
		} else if lower[start..].starts_with("http://") {
			7
		} else {
			from = start + 1;
			continue;
		};
		let mut end = start + scheme;
		let mut units = 0;
		for c in text[end..].chars() {
			if is_ws(c) || matches!(c, '"' | '\'' | '<' | '>') {
				break;
			}
			units += c.len_utf16();
			if units > MAX_URL_CHARS {
				break;
			}
			end += c.len_utf8();
		}
		if end == start + scheme {
			from = start + 1;
			continue;
		}
		urls.push(text[start..end].to_string());
		from = end;
	}
	urls
}

/// `extractLinks`.
pub fn extract_links(email: &ParsedEmail) -> Vec<Link> {
	let mut links: Vec<Link> = Vec::new();
	let mut seen = std::collections::HashSet::new();
	if !email.html.is_empty() {
		for (href, text) in html_anchors(&email.html) {
			if (href.starts_with("http://") || href.starts_with("https://"))
				&& seen.insert(href.clone())
			{
				links.push(Link {
					url: href,
					display_text: Some(text),
				});
			}
		}
	}
	let content = format!("{}\n{}", email.text, email.subject);
	let content = slice16(&content, MAX_SCAN_CHARS);
	for url in text_urls(content) {
		if links.len() >= MAX_LINKS {
			break;
		}
		let clean = url.trim_end_matches(['.', ',', ';', ':', ')']).to_string();
		if seen.insert(clean.clone()) {
			links.push(Link {
				url: clean,
				display_text: None,
			});
		}
	}
	links
}

/// How one HEAD request went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeFailure {
	Blocked,
	Timeout,
	Connection,
}

/// The HEAD request behind `probeUrl` (the pinned client in production).
pub trait Prober: Sync {
	fn head(&self, url: &str) -> impl Future<Output = Result<u16, ProbeFailure>> + Send;
}

impl Prober for PinnedClient {
	async fn head(&self, url: &str) -> Result<u16, ProbeFailure> {
		let mut request = PinnedRequest::get(url);
		request.method = Method::HEAD;
		request.headers = vec![("User-Agent".into(), PROBE_USER_AGENT.into())];
		request.timeout = PROBE_TIMEOUT;
		request.allow_http = false;
		request.allow_private = false;
		request.max_bytes = PROBE_MAX_BYTES;
		request.on_overflow = Overflow::Truncate;
		request.allowed_ports = AllowedPorts::Only(&[443]);
		match self.request(request).await {
			Ok(response) => Ok(response.status),
			Err(error) => Err(match error.kind {
				ErrorKind::Ssrf => ProbeFailure::Blocked,
				ErrorKind::Timeout => ProbeFailure::Timeout,
				ErrorKind::Network => ProbeFailure::Connection,
			}),
		}
	}
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
	pub status: Option<u16>,
	pub ok: bool,
	pub skipped: bool,
	pub error: Option<&'static str>,
}

/// `probeUrl`: only `https://` on the default port, no credentials, not a
/// blocked host name or address.
pub async fn probe_url<P: Prober>(url: &str, prober: &P) -> ProbeResult {
	let Ok(parsed) = Url::parse(url) else {
		return ProbeResult {
			status: None,
			ok: false,
			skipped: false,
			error: Some("Invalid URL"),
		};
	};
	if parsed.scheme() != "https"
		|| parsed.port().is_some_and(|p| p != 443)
		|| !parsed.username().is_empty()
		|| parsed.password().is_some()
	{
		return ProbeResult {
			status: None,
			ok: true,
			skipped: true,
			error: None,
		};
	}
	let host = parsed.host_str().unwrap_or_default();
	let host = host.trim_start_matches('[').trim_end_matches(']');
	if is_blocked_hostname(host) {
		return ProbeResult {
			status: None,
			ok: false,
			skipped: false,
			error: Some("Blocked destination"),
		};
	}
	match prober.head(parsed.as_str()).await {
		Ok(status) => ProbeResult {
			status: Some(status),
			ok: status < 400,
			skipped: false,
			error: None,
		},
		Err(failure) => ProbeResult {
			status: None,
			ok: false,
			skipped: false,
			error: Some(match failure {
				ProbeFailure::Blocked => "Blocked destination",
				ProbeFailure::Timeout => "Timeout",
				ProbeFailure::Connection => "Connection failed",
			}),
		},
	}
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
	text.get(..prefix.len())
		.is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

fn host_of(url: &str) -> Option<String> {
	Url::parse(url)
		.ok()
		.map(|u| u.host_str().unwrap_or_default().to_lowercase())
}

pub struct LinksCheck {
	pub category: CategoryResult,
	pub total_links: usize,
	pub broken_links: Vec<String>,
	pub shorteners: Vec<String>,
	pub insecure_links: Vec<String>,
}

pub async fn check_links<P: Prober>(links: &[Link], prober: &P) -> LinksCheck {
	let mut items = Vec::new();
	let mut total: f64 = 0.0;
	let mut shorteners: Vec<String> = Vec::new();
	let mut insecure: Vec<String> = Vec::new();
	let mut deceptive: Vec<(String, String)> = Vec::new();

	for link in links {
		let lower = link.url.to_lowercase();
		if lower.starts_with("http://") {
			insecure.push(link.url.clone());
		}
		for short in SHORTENERS {
			if lower.contains(short) && !shorteners.iter().any(|s| s == short) {
				shorteners.push((*short).to_string());
			}
		}
		if let Some(text) = link.display_text.as_deref()
			&& (starts_with_ignore_case(text, "https://")
				|| starts_with_ignore_case(text, "http://"))
			&& let (Some(shown), Some(target)) = (host_of(text), host_of(&link.url))
			&& shown != target
		{
			deceptive.push((text.to_string(), link.url.clone()));
		}
	}

	if !deceptive.is_empty() {
		total += -2.5;
		items.push(
			CheckItem::new(
				"links-deceptive",
				"Mismatched link display URL (Phishing Indicator)",
				-2.5,
				CheckStatus::Fail,
				"Link text displays a URL that points to a completely different domain.",
			)
			.details(
				deceptive
					.iter()
					.map(|(text, href)| format!("• Display text: \"{text}\" points to \"{href}\""))
					.collect(),
			)
			.recommendations(vec![
				"Ensure link text matches the actual destination URL or use non-URL descriptive anchor text (e.g. 'View Dashboard').".into(),
			]),
		);
	}

	if !shorteners.is_empty() {
		let penalty = -(2.0_f64).min(shorteners.len() as f64);
		total += penalty;
		items.push(
			CheckItem::new(
				"links-shortener",
				format!("Generic URL Shortener detected ({})", shorteners.join(", ")),
				penalty,
				CheckStatus::Fail,
				"Spam filters heavily penalize link shorteners because they hide the true destination.",
			)
			.details(
				shorteners
					.iter()
					.map(|s| format!("• Detected shortener domain: {s}"))
					.collect(),
			)
			.recommendations(vec![
				"Use direct branded domain links instead of generic URL shorteners.".into(),
			]),
		);
	}

	if !insecure.is_empty() {
		total += -0.5;
		items.push(
			CheckItem::new(
				"links-http",
				format!("Insecure HTTP links ({} found)", insecure.len()),
				-0.5,
				CheckStatus::Warn,
				format!(
					"{} link(s) use unencrypted http:// instead of https://.",
					insecure.len()
				),
			)
			.details(insecure.iter().take(3).map(|l| format!("• {l}")).collect())
			.recommendations(vec![
				"Update all links in your template to use HTTPS.".into(),
			]),
		);
	}

	let sample: Vec<&Link> = links
		.iter()
		.filter(|l| l.url.to_lowercase().starts_with("https://"))
		.take(MAX_PROBES)
		.collect();
	let results = join_all(sample.iter().map(|l| probe_url(&l.url, prober))).await;
	let broken: Vec<String> = sample
		.iter()
		.zip(results)
		.filter(|(_, r)| !r.ok)
		.map(|(l, r)| {
			let reason = match r.status {
				Some(status) if status != 0 => format!("HTTP {status}"),
				_ => r.error.unwrap_or("undefined").to_string(),
			};
			format!("{} ({reason})", l.url)
		})
		.collect();
	if !broken.is_empty() {
		let penalty = -(1.5_f64).min(broken.len() as f64 * 0.5);
		total += penalty;
		items.push(
			CheckItem::new(
				"links-broken",
				format!("Unreachable or broken links ({})", broken.len()),
				penalty,
				CheckStatus::Warn,
				"Some links in the email returned HTTP error codes or timed out during verification.",
			)
			.details(broken.iter().map(|b| format!("• {b}")).collect())
			.recommendations(vec![
				"Verify that all links in your campaign lead to live, accessible web pages.".into(),
			]),
		);
	}

	let count = links.len();
	if count > 0 && total == 0.0 {
		items.push(CheckItem::new(
			"links-clean",
			format!("Links verified ({count} links found)"),
			0.0,
			CheckStatus::Pass,
			format!(
				"All {count} extracted links use HTTPS, point to matching domains, and are reachable."
			),
		));
	} else if count == 0 {
		items.push(CheckItem::new(
			"links-none",
			"No links detected",
			0.0,
			CheckStatus::Pass,
			"Message contains no external URLs.",
		));
	}

	let status = if total <= -1.5 {
		CheckStatus::Fail
	} else if total < 0.0 {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	};
	LinksCheck {
		category: CategoryResult {
			id: "links".into(),
			title: "Links & URLs".into(),
			mark: total.max(-4.0),
			status,
			items,
		},
		total_links: count,
		broken_links: broken,
		shorteners,
		insecure_links: insecure,
	}
}

#[cfg(test)]
pub mod stub {
	//! The transport `capture.ts` used, keyed on the URL.

	use super::*;

	pub struct StubProber {
		pub calls: std::sync::Mutex<Vec<String>>,
	}

	impl StubProber {
		pub fn new() -> Self {
			Self {
				calls: std::sync::Mutex::new(Vec::new()),
			}
		}
	}

	impl Prober for StubProber {
		async fn head(&self, url: &str) -> Result<u16, ProbeFailure> {
			self.calls.lock().expect("lock").push(url.to_string());
			if url.contains("broken.") {
				return Ok(404);
			}
			if url.contains("timeout.") {
				return Err(ProbeFailure::Timeout);
			}
			if url.contains("refused.") {
				return Err(ProbeFailure::Connection);
			}
			if url.contains("blocked.") {
				return Err(ProbeFailure::Blocked);
			}
			Ok(if url.contains("h1.") { 302 } else { 200 })
		}
	}
}
