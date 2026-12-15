//! `lib/engagement-context.ts`: what an open pixel or click request tells
//! us about the reader (`EngagementContext`), the stored raw request
//! (`rawRequest`, credentials dropped) and GeoIP (`lookupGeo`,
//! `GEOIP_DB_PATH`, maxminddb).
//!
//! Mail providers often fetch images themselves (Gmail, Yahoo, Apple Mail
//! Privacy Protection). Then the request describes the provider's proxy,
//! not the reader, so device and location are left empty and `proxied` is
//! set.
//!
//! `ua-parser-js` is ported in [`super::ua_parser`] (browser/OS names and
//! device type, checked against the library's output).

use std::{collections::BTreeMap, net::IpAddr, sync::LazyLock};

use axum::http::HeaderMap;
use regex::bytes::Regex;
use serde::{Deserialize, Serialize};

use super::ua_parser::{self, DeviceType};

/// What the request says about the reader, parsed for display (stored as
/// `email_event.metadata`; key order as in TS).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngagementContext {
	/// Email client or provider, e.g. "Gmail", "Apple Mail", "Outlook".
	pub client: Option<String>,
	/// `desktop` / `mobile` / `tablet`.
	pub device: Option<&'static str>,
	pub os: Option<String>,
	pub browser: Option<String>,
	/// Fetched by the provider's image proxy; device and place are unknown.
	pub proxied: bool,
	/// Not a person: Apple's privacy prefetch or a security scanner.
	pub machine: bool,
	/// `apple_privacy` / `security_scanner`.
	pub machine_reason: Option<&'static str>,
	/// ISO 3166-1 alpha-2, from a local GeoIP database when configured.
	pub country: Option<String>,
	pub city: Option<String>,
}

/// `Classified`: the context without the place.
pub type Classified = EngagementContext;

fn ci(pattern: &str) -> Regex {
	Regex::new(&format!("(?i-u){pattern}")).expect("valid engagement regex")
}

fn cs(pattern: &str) -> Regex {
	Regex::new(&format!("(?-u){pattern}")).expect("valid engagement regex")
}

static SCANNER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
	ci(
		r"barracuda|mimecast|proofpoint|symantec|messagelabs|trendmicro|forcepoint|sophos|fortinet|zscaler|ironport|cisco|bitdefender|kaspersky|python-requests|python-urllib|curl/|wget/|go-http-client|okhttp|java/|headlesschrome|phantomjs|\bbot\b|crawler|spider|scanner",
	)
});
static GMAIL_PROXY: LazyLock<Regex> = LazyLock::new(|| ci(r"GoogleImageProxy|ggpht\.com"));
static YAHOO_PROXY: LazyLock<Regex> = LazyLock::new(|| ci(r"YahooMailProxy"));
static OUTLOOK: LazyLock<Regex> =
	LazyLock::new(|| ci(r"Microsoft Outlook|ms-office|MSOffice|Outlook-(iOS|Android)"));
static THUNDERBIRD: LazyLock<Regex> = LazyLock::new(|| ci(r"Thunderbird"));
static APPLE_WEBKIT: LazyLock<Regex> = LazyLock::new(|| cs(r"AppleWebKit"));
static APPLE_DEVICE: LazyLock<Regex> = LazyLock::new(|| cs(r"Macintosh|iPhone|iPad"));
static BROWSER_TOKEN: LazyLock<Regex> =
	LazyLock::new(|| cs(r"Safari|Chrome|CriOS|FxiOS|Firefox|Edg"));

/// `deviceFromUa`: `{ device, os }`.
fn device_from_ua(parsed: &ua_parser::UaResult) -> (Option<&'static str>, Option<String>) {
	let device = match parsed.device_type {
		Some(DeviceType::Mobile) => Some("mobile"),
		Some(DeviceType::Tablet) => Some("tablet"),
		_ if parsed.os_name.as_deref().is_some_and(|n| !n.is_empty()) => Some("desktop"),
		_ => None,
	};
	(device, parsed.os_name.clone())
}

fn with_device(mut c: Classified, ua: &str) -> Classified {
	let (device, os) = device_from_ua(&ua_parser::parse(ua));
	c.device = device;
	c.os = os;
	c
}

fn scanner() -> Classified {
	Classified {
		machine: true,
		machine_reason: Some("security_scanner"),
		..Default::default()
	}
}

/// `(userAgent ?? "").trim()`.
fn trimmed(user_agent: Option<&str>) -> &str {
	crate::js::js_trim(user_agent.unwrap_or(""))
}

/// `classifyOpen`: the request that loaded the open-tracking pixel.
pub fn classify_open(user_agent: Option<&str>) -> Classified {
	let ua = trimmed(user_agent);
	if ua.is_empty() {
		return scanner();
	}
	let bytes = ua.as_bytes();

	if GMAIL_PROXY.is_match(bytes) {
		return Classified {
			client: Some("Gmail".into()),
			proxied: true,
			..Default::default()
		};
	}
	if YAHOO_PROXY.is_match(bytes) {
		return Classified {
			client: Some("Yahoo Mail".into()),
			proxied: true,
			..Default::default()
		};
	}
	// Apple Mail Privacy Protection prefetches every image through Apple's
	// proxies with a bare user agent, whether or not anyone reads the email.
	if ua == "Mozilla/5.0" {
		return Classified {
			client: Some("Apple Mail".into()),
			proxied: true,
			machine: true,
			machine_reason: Some("apple_privacy"),
			..Default::default()
		};
	}
	if SCANNER_PATTERN.is_match(bytes) {
		return scanner();
	}

	if OUTLOOK.is_match(bytes) {
		let c = Classified {
			client: Some("Outlook".into()),
			..Default::default()
		};
		return with_device(c, ua);
	}
	if THUNDERBIRD.is_match(bytes) {
		let c = Classified {
			client: Some("Thunderbird".into()),
			..Default::default()
		};
		return with_device(c, ua);
	}
	// Apple Mail with privacy protection off: WebKit without a browser token.
	if APPLE_WEBKIT.is_match(bytes)
		&& APPLE_DEVICE.is_match(bytes)
		&& !BROWSER_TOKEN.is_match(bytes)
	{
		let c = Classified {
			client: Some("Apple Mail".into()),
			..Default::default()
		};
		return with_device(c, ua);
	}

	let parsed = ua_parser::parse(ua);
	let browser = parsed.browser_name.clone();
	let (device, os) = device_from_ua(&parsed);
	Classified {
		client: browser
			.as_deref()
			.is_some_and(|b| !b.is_empty())
			.then(|| "Webmail".to_string()),
		browser,
		device,
		os,
		..Default::default()
	}
}

/// `classifyClick`: the request that followed a tracked link.
pub fn classify_click(user_agent: Option<&str>) -> Classified {
	let ua = trimmed(user_agent);
	if ua.is_empty() || SCANNER_PATTERN.is_match(ua.as_bytes()) {
		return scanner();
	}
	let parsed = ua_parser::parse(ua);
	let (device, os) = device_from_ua(&parsed);
	Classified {
		browser: parsed.browser_name,
		device,
		os,
		..Default::default()
	}
}

/// `clientIpFrom`: the client address under the shared policy
/// (`@reloop/auth`): the X-Forwarded-For entry our proxy wrote, counted
/// from the right, then the socket address. Client-written entries,
/// x-real-ip and cf-connecting-ip are ignored, so a recipient cannot plant
/// an address in engagement data.
pub fn client_ip_from(headers: &HeaderMap, socket_ip: Option<IpAddr>) -> Option<String> {
	reloop_service::middleware::client_ip::client_ip(headers, socket_ip).map(|ip| ip.to_string())
}

/// Never persisted: a tracking request has no business carrying these.
const CREDENTIAL_HEADERS: &[&str] = &["cookie", "authorization", "proxy-authorization"];

/// A header value as Bun's `Headers` gives it (bytes read as Latin-1).
fn header_text(value: &axum::http::HeaderValue) -> String {
	value.as_bytes().iter().map(|b| char::from(*b)).collect()
}

/// `headers.get(name)` as Bun's request headers answer it (the last line
/// of a repeated header).
pub fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
	headers.get_all(name).iter().next_back().map(header_text)
}

/// `rawRequest`'s result: stored on the event as `request_headers` and
/// `client_ip`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRequest {
	/// Lowercased names, sorted (Bun's `Headers.forEach` order).
	pub request_headers: BTreeMap<String, String>,
	pub client_ip: Option<String>,
}

/// `rawRequest`: the request as received, minus credentials.
pub fn raw_request(headers: &HeaderMap, socket_ip: Option<IpAddr>) -> RawRequest {
	let mut request_headers = BTreeMap::new();
	for (name, value) in headers {
		let name = name.as_str().to_lowercase();
		if !CREDENTIAL_HEADERS.contains(&name.as_str()) {
			// A repeated header keeps its last line, as in Bun.
			request_headers.insert(name, header_text(value));
		}
	}
	RawRequest {
		request_headers,
		client_ip: client_ip_from(headers, socket_ip),
	}
}

/// The fields `lookupGeo` reads from a GeoLite2-City / DB-IP City Lite
/// record.
#[derive(Deserialize, Default)]
struct GeoRecord {
	#[serde(default)]
	country: Option<GeoCountry>,
	#[serde(default)]
	city: Option<GeoCity>,
}

#[derive(Deserialize, Default)]
struct GeoCountry {
	#[serde(default)]
	iso_code: Option<String>,
}

#[derive(Deserialize, Default)]
struct GeoCity {
	#[serde(default)]
	names: Option<BTreeMap<String, String>>,
}

/// The GeoIP reader, opened once from `GEOIP_DB_PATH` (none when unset or
/// unreadable: locations stay empty). Held in `AppState::geo`.
#[derive(Default)]
pub struct GeoIp {
	reader: Option<maxminddb::Reader<Vec<u8>>>,
}

impl GeoIp {
	/// `openGeoReader`. Must not fail: log and return an empty reader.
	pub fn from_env() -> Self {
		let path = std::env::var("GEOIP_DB_PATH").unwrap_or_default();
		if path.is_empty() {
			return Self::default();
		}
		match maxminddb::Reader::open_readfile(&path) {
			Ok(reader) => Self {
				reader: Some(reader),
			},
			Err(error) => {
				tracing::error!(%error, "GeoIP database unavailable at {path}:");
				Self::default()
			}
		}
	}

	/// `lookupGeo`: country and city from the local .mmdb.
	pub fn lookup(&self, ip: Option<&str>) -> (Option<String>, Option<String>) {
		let none = (None, None);
		let Some(ip) = ip.filter(|ip| !ip.is_empty()) else {
			return none;
		};
		let Some(reader) = &self.reader else {
			return none;
		};
		let Ok(address) = ip.parse::<IpAddr>() else {
			return none;
		};
		let hit = reader
			.lookup(address)
			.ok()
			.and_then(|result| result.decode::<GeoRecord>().ok().flatten());
		match hit {
			Some(record) => (
				record.country.and_then(|c| c.iso_code),
				record
					.city
					.and_then(|c| c.names)
					.and_then(|mut names| names.remove("en")),
			),
			None => none,
		}
	}
}

/// `kind` of `engagementContext`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngagementKind {
	Open,
	Click,
}

/// `engagementContext`.
pub fn engagement_context(
	geo: &GeoIp,
	kind: EngagementKind,
	headers: &HeaderMap,
	socket_ip: Option<IpAddr>,
) -> EngagementContext {
	let user_agent = header_value(headers, "user-agent");
	let mut context = match kind {
		EngagementKind::Open => classify_open(user_agent.as_deref()),
		EngagementKind::Click => classify_click(user_agent.as_deref()),
	};
	// A proxy's or scanner's address says where Google, Apple or the
	// scanner is, not the reader.
	if !(context.proxied || context.machine) {
		let (country, city) = geo.lookup(client_ip_from(headers, socket_ip).as_deref());
		context.country = country;
		context.city = city;
	}
	context
}

/// Ported from `test/engagement-context.test.ts`.
#[cfg(test)]
mod tests {
	use super::*;

	const GMAIL: &str =
		"Mozilla/5.0 (Windows NT 5.1; rv:11.0) Gecko Firefox/11.0 (via ggpht.com GoogleImageProxy)";
	const YAHOO: &str = "YahooMailProxy; https://help.yahoo.com/kb/yahoo-mail-proxy-SLN28749.html";
	const APPLE_MPP: &str = "Mozilla/5.0";
	const APPLE_MAIL_MAC: &str =
		"Mozilla/5.0 (Macintosh; Intel Mac OS X 14_5) AppleWebKit/605.1.15 (KHTML, like Gecko)";
	const APPLE_MAIL_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148";
	const OUTLOOK_DESKTOP: &str =
		"Mozilla/4.0 (compatible; ms-office; MSOffice 16) Microsoft Outlook 16.0.17531; Pro";
	const THUNDERBIRD_UA: &str =
		"Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Thunderbird/128.3.0";
	const CHROME_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
	const SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1";
	const MIMECAST: &str = "Mimecast Security Scanner";
	const CURL: &str = "curl/8.7.1";

	fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
		let mut map = HeaderMap::new();
		for (name, value) in pairs {
			map.append(*name, value.parse().unwrap());
		}
		map
	}

	#[test]
	fn gmail_and_yahoo_opens_come_through_their_image_proxies() {
		let c = classify_open(Some(GMAIL));
		assert_eq!(c.client.as_deref(), Some("Gmail"));
		assert!(c.proxied);
		assert!(!c.machine);
		assert_eq!(c.device, None);
		let c = classify_open(Some(YAHOO));
		assert_eq!(c.client.as_deref(), Some("Yahoo Mail"));
		assert!(c.proxied);
	}

	#[test]
	fn apple_mail_privacy_protection_prefetch_is_a_machine_open() {
		let c = classify_open(Some(APPLE_MPP));
		assert_eq!(c.client.as_deref(), Some("Apple Mail"));
		assert!(c.machine);
		assert_eq!(c.machine_reason, Some("apple_privacy"));
	}

	#[test]
	fn apple_mail_without_privacy_protection_is_a_real_open_with_a_device() {
		let c = classify_open(Some(APPLE_MAIL_MAC));
		assert_eq!(c.client.as_deref(), Some("Apple Mail"));
		assert!(!c.machine);
		assert_eq!(c.device, Some("desktop"));
		assert_eq!(c.os.as_deref(), Some("macOS"));
		let c = classify_open(Some(APPLE_MAIL_IPHONE));
		assert_eq!(c.client.as_deref(), Some("Apple Mail"));
		assert_eq!(c.device, Some("mobile"));
		assert_eq!(c.os.as_deref(), Some("iOS"));
	}

	#[test]
	fn desktop_clients_are_named() {
		let c = classify_open(Some(OUTLOOK_DESKTOP));
		assert_eq!(c.client.as_deref(), Some("Outlook"));
		assert!(!c.machine);
		let c = classify_open(Some(THUNDERBIRD_UA));
		assert_eq!(c.client.as_deref(), Some("Thunderbird"));
		assert_eq!(c.os.as_deref(), Some("Linux"));
	}

	#[test]
	fn a_browser_loading_the_pixel_is_webmail() {
		let c = classify_open(Some(CHROME_MAC));
		assert_eq!(c.client.as_deref(), Some("Webmail"));
		assert_eq!(c.browser.as_deref(), Some("Chrome"));
		assert_eq!(c.device, Some("desktop"));
	}

	#[test]
	fn scanners_and_empty_agents_are_machine_opens() {
		for ua in [Some(MIMECAST), Some(CURL), Some(""), None] {
			let c = classify_open(ua);
			assert!(c.machine, "{ua:?}");
			assert_eq!(c.machine_reason, Some("security_scanner"));
		}
	}

	#[test]
	fn classify_click_reads_the_readers_browser_and_device() {
		let c = classify_click(Some(SAFARI_IPHONE));
		assert_eq!(c.browser.as_deref(), Some("Mobile Safari"));
		assert_eq!(c.device, Some("mobile"));
		assert_eq!(c.os.as_deref(), Some("iOS"));
		assert!(!c.machine);
	}

	#[test]
	fn link_scanners_are_flagged() {
		assert!(classify_click(Some(MIMECAST)).machine);
	}

	// clientIpFrom: the default policy (one trusted hop, no Cloudflare).

	#[test]
	fn takes_the_entry_our_proxy_wrote_not_the_clients() {
		let h = headers(&[
			("x-forwarded-for", "6.6.6.6, 203.0.113.9"),
			("cf-connecting-ip", "198.51.100.1"),
			("x-real-ip", "198.51.100.2"),
		]);
		assert_eq!(
			client_ip_from(&h, Some("10.0.0.2".parse().unwrap())).as_deref(),
			Some("203.0.113.9")
		);
	}

	#[test]
	fn ignores_forged_x_real_ip_and_cf_connecting_ip() {
		let h = headers(&[
			("cf-connecting-ip", "198.51.100.1"),
			("x-real-ip", "198.51.100.2"),
		]);
		assert_eq!(
			client_ip_from(&h, Some("192.0.2.4".parse().unwrap())).as_deref(),
			Some("192.0.2.4")
		);
		assert_eq!(client_ip_from(&h, None), None);
	}

	#[test]
	fn ignores_garbage_and_falls_back_to_the_socket() {
		let h = headers(&[("x-forwarded-for", "not-an-ip")]);
		assert_eq!(
			client_ip_from(&h, Some("192.0.2.4".parse().unwrap())).as_deref(),
			Some("192.0.2.4")
		);
	}

	#[test]
	fn parsed_fields_skip_geo_for_proxies_and_leave_the_ip_to_the_raw_columns() {
		let h = headers(&[("user-agent", GMAIL), ("x-forwarded-for", "203.0.113.9")]);
		let ctx = engagement_context(&GeoIp::default(), EngagementKind::Open, &h, None);
		assert_eq!(ctx.client.as_deref(), Some("Gmail"));
		assert_eq!((ctx.country.clone(), ctx.city.clone()), (None, None));
		assert!(!serde_json::to_string(&ctx).unwrap().contains("203.0.113.9"));
	}

	#[test]
	fn keeps_every_header_and_the_client_ip_minus_credentials() {
		let h = headers(&[
			("user-agent", OUTLOOK_DESKTOP),
			("accept-language", "de-DE"),
			("x-forwarded-for", "203.0.113.9"),
			("cookie", "session=secret"),
			("authorization", "Bearer rl_secret"),
		]);
		let raw = raw_request(&h, Some("10.0.0.2".parse().unwrap()));
		assert_eq!(raw.client_ip.as_deref(), Some("203.0.113.9"));
		assert_eq!(raw.request_headers["user-agent"], OUTLOOK_DESKTOP);
		assert_eq!(raw.request_headers["accept-language"], "de-DE");
		assert_eq!(raw.request_headers["x-forwarded-for"], "203.0.113.9");
		assert!(!raw.request_headers.contains_key("cookie"));
		assert!(!raw.request_headers.contains_key("authorization"));
	}

	#[test]
	fn context_serializes_in_ts_key_order() {
		let json = serde_json::to_string(&classify_open(Some(APPLE_MPP))).unwrap();
		assert_eq!(
			json,
			r#"{"client":"Apple Mail","device":null,"os":null,"browser":null,"proxied":true,"machine":true,"machineReason":"apple_privacy","country":null,"city":null}"#
		);
	}

	#[test]
	fn repeated_headers_keep_the_last_line_like_bun() {
		let h = headers(&[
			("x-a", "1"),
			("x-a", "2"),
			("user-agent", "a"),
			("user-agent", CURL),
		]);
		assert_eq!(raw_request(&h, None).request_headers["x-a"], "2");
		assert!(classify_open(header_value(&h, "user-agent").as_deref()).machine);
	}
}
