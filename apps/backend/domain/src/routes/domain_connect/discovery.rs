//! A port of `utils/domain-connect-discovery.ts` (group `verify`). Outbound
//! HTTP goes through `reloop_webhook_delivery::http::PinnedClient` (the TS
//! `requestPinned`); the `_domainconnect` TXT lookup through `state.resolver`.
//!
//! SSRF: everything here is chosen by whoever controls the customer's DNS.
//! The `_domainconnect` TXT picks the settings host, and the settings JSON
//! picks `urlAPI` (fetched by us) and `urlSyncUX` (where we send the user).
//! So:
//! - the TXT must be a public DNS name (no IP literal, port or credentials);
//! - `urlAPI` / `urlSyncUX` must be https on the default port, a DNS name,
//!   and on the same site as the TXT host (Cloudflare: api.cloudflare.com →
//!   dash.cloudflare.com), so provider JSON cannot aim us or the user at a
//!   third party;
//! - every fetch goes through the shared pinned client: https:443 only, every
//!   resolved address must be public, the socket connects to the vetted IP
//!   (no DNS rebinding), redirects are not followed, and the body is capped.
//!
//! The pinned client and the resolver are behind [`Transport`] and
//! [`TxtResolver`] so tests can stub them, as the TS tests passed a
//! `transport` and mocked `@reloop/dns/resolver`.

use std::{future::Future, net::IpAddr, time::Duration, time::Instant};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use reloop_dns::{DnsResolver, Lookup};
use reloop_webhook_delivery::http::{
	AllowedPorts, Overflow, PinnedClient, PinnedError, PinnedRequest, PinnedResponse,
};
use reqwest::{Method, Url};
use serde_json::Value;

use super::models::DcProvider;
use crate::extract::js_len;

/// Wall-clock budget per provider call.
const DC_TIMEOUT: Duration = Duration::from_millis(10_000);
/// Settings JSON is a few hundred bytes; never buffer more than this.
const DC_MAX_BYTES: usize = 64 * 1024;

/// `PinnedTransport`: one pinned request.
pub trait Transport: Sync {
	fn send(
		&self,
		input: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send;
}

/// `requestPinned`, the default transport.
impl Transport for PinnedClient {
	fn send(
		&self,
		input: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send {
		self.request(input)
	}
}

/// `resolver.resolveTxt`: Node's `string[][]`, or an error (Node throws on
/// NXDOMAIN, NODATA and failures alike).
pub trait TxtResolver: Sync {
	fn resolve_txt(
		&self,
		name: &str,
	) -> impl Future<Output = Result<Vec<Vec<String>>, String>> + Send;
}

impl TxtResolver for DnsResolver {
	async fn resolve_txt(&self, name: &str) -> Result<Vec<Vec<String>>, String> {
		match self.txt_chunks(name).await {
			Lookup::Answer(records) => Ok(records),
			Lookup::NoData => Err(format!("queryTxt ENODATA {name}")),
			Lookup::NxDomain => Err(format!("queryTxt ENOTFOUND {name}")),
			Lookup::Failed(failure) => Err(format!("queryTxt {} {name}", failure.node_code())),
		}
	}
}

/// `DCSettings`.
#[derive(Debug, Clone, PartialEq)]
pub struct DcSettings {
	pub provider_id: String,
	pub provider_name: String,
	pub provider_display_name: Option<String>,
	/// URL for the sync flow consent page.
	pub url_sync_ux: Option<String>,
	/// REST API base URL.
	pub url_api: String,
	pub width: Option<f64>,
	pub height: Option<f64>,
}

/// `DCDiscoveryResult`.
#[derive(Debug, Clone, PartialEq)]
pub struct DcDiscoveryResult {
	pub supported: bool,
	pub template_supported: bool,
	pub provider: Option<DcProvider>,
	pub url_sync_ux: Option<String>,
	pub url_api: Option<String>,
	pub error: Option<String>,
}

impl DcDiscoveryResult {
	fn not_supported(error: &str) -> Self {
		Self {
			supported: false,
			template_supported: false,
			provider: None,
			url_sync_ux: None,
			url_api: None,
			error: Some(error.to_string()),
		}
	}
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'-')
	.remove(b'_')
	.remove(b'.')
	.remove(b'!')
	.remove(b'~')
	.remove(b'*')
	.remove(b'\'')
	.remove(b'(')
	.remove(b')');

/// JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
	utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// JavaScript's `\s` (what `/[\s?#@\\]/` matches as white space).
fn is_js_whitespace(c: char) -> bool {
	c.is_whitespace() || c == '\u{feff}'
}

/// `LABEL = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/`.
fn is_label(label: &str) -> bool {
	(1..=63).contains(&label.len())
		&& label
			.bytes()
			.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
		&& !label.starts_with('-')
		&& !label.ends_with('-')
}

/// `isPublicHostname`: a public DNS name: 2+ labels, alphabetic TLD, not an
/// IP literal.
pub fn is_public_hostname(hostname: &str) -> bool {
	let host = hostname.to_lowercase();
	if js_len(&host) > 253 || host.parse::<IpAddr>().is_ok() || host.starts_with('[') {
		return false;
	}
	let labels: Vec<&str> = host.split('.').collect();
	if labels.len() < 2 || !labels.iter().all(|label| is_label(label)) {
		return false;
	}
	let tld = labels.last().copied().unwrap_or_default();
	(2..=63).contains(&tld.len()) && tld.bytes().all(|b| b.is_ascii_lowercase())
}

/// `siteOf`: the site a hostname belongs to: its last two labels, or three
/// under a two-letter ccTLD with a short second level (`example.co.uk`). An
/// approximation of the public suffix list that is good enough to keep
/// provider URLs on the provider's own domain.
pub fn site_of(hostname: &str) -> String {
	let lower = hostname.to_lowercase();
	let labels: Vec<&str> = lower.split('.').collect();
	let tld = labels.last().copied().unwrap_or_default();
	let sld = if labels.len() >= 2 {
		labels[labels.len() - 2]
	} else {
		""
	};
	let take = if labels.len() >= 3
		&& js_len(tld) == 2
		&& matches!(
			sld,
			"co" | "com" | "net" | "org" | "gov" | "edu" | "ac" | "or" | "ne" | "go"
		) {
		3
	} else {
		2
	};
	labels[labels.len().saturating_sub(take)..].join(".")
}

/// `url.pathname.replace(/\/+$/, "")`.
fn path_without_trailing_slashes(url: &Url) -> &str {
	url.path().trim_end_matches('/')
}

/// `url.origin`.
fn origin(url: &Url) -> String {
	url.origin().ascii_serialization()
}

/// `parseDCHost`: parse a `_domainconnect` TXT value (`host[/path]`, e.g.
/// `api.cloudflare.com/client/v4/dns/domainconnect`) into a vetted https
/// base URL, or `None` when it is not a plain public host and path.
pub fn parse_dc_host(txt: &str) -> Option<Url> {
	let value = txt.trim_matches(is_js_whitespace).trim_end_matches('/');
	if value.is_empty()
		|| value
			.chars()
			.any(|c| is_js_whitespace(c) || matches!(c, '?' | '#' | '@' | '\\'))
		|| value.contains("://")
	{
		return None;
	}
	let url = Url::parse(&format!("https://{value}")).ok()?;
	if url.port().is_some() || !is_public_hostname(url.host_str().unwrap_or_default()) {
		return None;
	}
	Some(url)
}

/// `vetProviderUrl`: vet a URL from the provider's settings JSON: https,
/// default port, no credentials, query or fragment, and on the same site as
/// the TXT host. Returns it without a trailing slash (callers append
/// paths), or `None`.
pub fn vet_provider_url(raw: Option<&Value>, dc_host: &Url) -> Option<String> {
	let Some(Value::String(raw)) = raw else {
		return None;
	};
	if js_len(raw) > 2048 {
		return None;
	}
	let url = Url::parse(raw).ok()?;
	let hostname = url.host_str().unwrap_or_default();
	if url.scheme() != "https"
		|| url.port().is_some()
		|| !url.username().is_empty()
		|| !url.password().unwrap_or_default().is_empty()
		|| !url.query().unwrap_or_default().is_empty()
		|| !url.fragment().unwrap_or_default().is_empty()
		|| !is_public_hostname(hostname)
		|| site_of(hostname) != site_of(dc_host.host_str().unwrap_or_default())
	{
		return None;
	}
	Some(format!(
		"{}{}",
		origin(&url),
		path_without_trailing_slashes(&url)
	))
}

/// `providerGet`: one pinned GET to a provider.
async fn provider_get(
	transport: &impl Transport,
	url: &str,
) -> Result<PinnedResponse, PinnedError> {
	transport
		.send(PinnedRequest {
			url: url.to_string(),
			method: Method::GET,
			headers: vec![("accept".into(), "application/json".into())],
			body: None,
			timeout: DC_TIMEOUT,
			allow_http: false,
			// Never let the env's local-dev opt-out reach a customer-chosen host.
			allow_private: false,
			max_bytes: DC_MAX_BYTES,
			on_overflow: Overflow::Error,
			allowed_ports: AllowedPorts::Only(&[443]),
		})
		.await
}

fn elapsed_ms(t0: Instant) -> u128 {
	t0.elapsed().as_millis()
}

/// JavaScript's `String(value)` for a JSON value.
fn js_string(value: &Value) -> String {
	match value {
		Value::Null => "null".into(),
		Value::Bool(b) => b.to_string(),
		Value::Number(n) => match n.as_f64() {
			Some(f) if f.fract() == 0.0 && f.abs() < 1e21 => format!("{f:.0}"),
			_ => n.to_string(),
		},
		Value::String(s) => s.clone(),
		Value::Array(items) => items
			.iter()
			.map(|item| match item {
				Value::Null => String::new(),
				other => js_string(other),
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".into(),
	}
}

/// `String(raw.x ?? "")`.
fn js_string_or_empty(value: Option<&Value>) -> String {
	match value {
		None | Some(Value::Null) => String::new(),
		Some(value) => js_string(value),
	}
}

/// `discoverDomainConnect`: DNS TXT → settings API → template check.
pub async fn discover_domain_connect(
	resolver: &impl TxtResolver,
	transport: &impl Transport,
	root_domain: &str,
	provider_id: &str,
	service_id: &str,
) -> DcDiscoveryResult {
	let t0 = Instant::now();

	// Step 1: DNS TXT lookup for _domainconnect
	let Some(dc_host) = resolve_dc_host(resolver, root_domain).await else {
		tracing::info!("No Domain Connect TXT record found for {root_domain}");
		return DcDiscoveryResult::not_supported("DNS provider does not support Domain Connect");
	};

	// Step 2: Fetch provider settings
	let settings = fetch_dc_settings(transport, &dc_host, root_domain).await;
	let Some((settings, url_sync_ux)) =
		settings.and_then(|s| s.url_sync_ux.clone().map(|ux| (s, ux)))
	else {
		tracing::info!("Domain Connect settings missing urlSyncUX for {root_domain}");
		return DcDiscoveryResult::not_supported("DNS provider does not support synchronous flow");
	};

	// Step 3: Check if our template is onboarded
	let template_ok =
		check_template_support(transport, &settings.url_api, provider_id, service_id).await;

	let display_name = settings
		.provider_display_name
		.clone()
		.filter(|name| !name.is_empty())
		.unwrap_or_else(|| settings.provider_name.clone());
	tracing::info!(
		"DC discovery for {root_domain}: supported=true templateSupported={template_ok} provider={display_name} ({}ms)",
		elapsed_ms(t0)
	);

	DcDiscoveryResult {
		supported: true,
		template_supported: template_ok,
		provider: Some(DcProvider {
			id: settings.provider_id,
			name: settings.provider_name,
			display_name,
		}),
		url_sync_ux: Some(url_sync_ux),
		url_api: Some(settings.url_api),
		error: (!template_ok).then(|| {
			"DNS provider supports Domain Connect but has not onboarded the Reloop template yet"
				.to_string()
		}),
	}
}

/// `resolveDCHost`: resolve the `_domainconnect` TXT record → the
/// provider's DC API base (`host[/path]`), or `None` when missing or not a
/// plain public host.
pub async fn resolve_dc_host(resolver: &impl TxtResolver, root_domain: &str) -> Option<String> {
	let t0 = Instant::now();
	let name = format!("_domainconnect.{root_domain}");
	let records = match resolver.resolve_txt(&name).await {
		Ok(records) => records,
		Err(error) => {
			tracing::warn!(
				"DC DNS lookup failed for {name} ({}ms): {error}",
				elapsed_ms(t0)
			);
			return None;
		}
	};
	// `records.flat()[0] || null`: the first character-string.
	let raw = records
		.into_iter()
		.flatten()
		.next()
		.filter(|raw| !raw.is_empty());
	let parsed = raw.as_deref().and_then(parse_dc_host);
	if raw.is_some() && parsed.is_none() {
		tracing::warn!(
			"DC DNS lookup {name}: ignoring unsafe value ({}ms)",
			elapsed_ms(t0)
		);
		return None;
	}
	tracing::info!(
		"DC DNS lookup {name}: {} ({}ms)",
		raw.as_deref().unwrap_or("(empty)"),
		elapsed_ms(t0)
	);
	parsed.map(|url| {
		format!(
			"{}{}",
			url.host_str().unwrap_or_default(),
			path_without_trailing_slashes(&url)
		)
	})
}

/// `fetchDCSettings`: fetch the Domain Connect settings from the provider.
/// `urlAPI` and `urlSyncUX` come back vetted (see the module docs); a
/// settings document without a usable `urlAPI` is treated as unsupported.
pub async fn fetch_dc_settings(
	transport: &impl Transport,
	dc_host: &str,
	domain: &str,
) -> Option<DcSettings> {
	let base = parse_dc_host(dc_host)?;
	let url = format!(
		"{}{}/v2/{}/settings",
		origin(&base),
		path_without_trailing_slashes(&base),
		encode_uri_component(domain)
	);
	let t0 = Instant::now();
	let response = match provider_get(transport, &url).await {
		Ok(response) => response,
		Err(error) => {
			tracing::error!(
				"DC settings fetch error: {url} ({}ms): {error}",
				elapsed_ms(t0)
			);
			return None;
		}
	};
	if !(200..300).contains(&response.status) {
		tracing::warn!(
			"DC settings fetch failed: {url} → HTTP {} ({}ms)",
			response.status,
			elapsed_ms(t0)
		);
		return None;
	}
	let raw: Value = match serde_json::from_str(&response.body) {
		Ok(Value::Null) => {
			tracing::error!(
				"DC settings fetch error: {url} ({}ms): TypeError: null is not an object",
				elapsed_ms(t0)
			);
			return None;
		}
		Ok(raw) => raw,
		Err(error) => {
			tracing::error!(
				"DC settings fetch error: {url} ({}ms): SyntaxError: {error}",
				elapsed_ms(t0)
			);
			return None;
		}
	};
	let Some(url_api) = vet_provider_url(raw.get("urlAPI"), &base) else {
		tracing::warn!("DC settings from {url} have an unsafe or missing urlAPI");
		return None;
	};
	let settings = DcSettings {
		provider_id: js_string_or_empty(raw.get("providerId")),
		provider_name: js_string_or_empty(raw.get("providerName")),
		provider_display_name: raw
			.get("providerDisplayName")
			.and_then(Value::as_str)
			.map(str::to_string),
		url_sync_ux: vet_provider_url(raw.get("urlSyncUX"), &base),
		url_api,
		width: raw.get("width").and_then(Value::as_f64),
		height: raw.get("height").and_then(Value::as_f64),
	};
	tracing::info!(
		"DC settings fetch: {url} → provider={} ({}ms)",
		settings
			.provider_display_name
			.as_deref()
			.filter(|name| !name.is_empty())
			.unwrap_or(&settings.provider_name),
		elapsed_ms(t0)
	);
	Some(settings)
}

/// `checkTemplateSupport`: whether a provider has onboarded a specific
/// template. `url_api` must already be vetted by [`fetch_dc_settings`]; the
/// pinned client still refuses private addresses and other ports.
pub async fn check_template_support(
	transport: &impl Transport,
	url_api: &str,
	provider_id: &str,
	service_id: &str,
) -> bool {
	let url = format!(
		"{url_api}/v2/domainTemplates/providers/{}/services/{}",
		encode_uri_component(provider_id),
		encode_uri_component(service_id)
	);
	let t0 = Instant::now();
	match provider_get(transport, &url).await {
		Ok(response) => {
			let elapsed = elapsed_ms(t0);
			let ok = (200..300).contains(&response.status);
			if !ok {
				tracing::warn!(
					"DC template check failed: {url} → HTTP {} ({elapsed}ms)",
					response.status
				);
			}
			tracing::info!(
				"DC template check: {provider_id}/{service_id} → HTTP {} ({elapsed}ms)",
				response.status
			);
			ok
		}
		Err(error) => {
			tracing::error!(
				"DC template check error: {url} ({}ms): {error}",
				elapsed_ms(t0)
			);
			false
		}
	}
}

/// `test/domain-connect-discovery.test.ts`.
#[cfg(test)]
mod tests {
	use std::{collections::HashMap, sync::Mutex};

	use serde_json::json;

	use super::*;

	/// The mocked `@reloop/dns/resolver`.
	struct StubResolver(HashMap<&'static str, &'static str>);

	fn resolver() -> StubResolver {
		StubResolver(HashMap::from([
			(
				"_domainconnect.example.com",
				"api.domainconnect.godaddy.com",
			),
			(
				"_domainconnect.cf.example",
				"api.cloudflare.com/client/v4/dns/domainconnect",
			),
			("_domainconnect.internal.example", "169.254.169.254"),
			("_domainconnect.port.example", "metadata.example.org:8080"),
			("_domainconnect.evil.example", "evil.example"),
		]))
	}

	impl TxtResolver for StubResolver {
		async fn resolve_txt(&self, name: &str) -> Result<Vec<Vec<String>>, String> {
			match self.0.get(name) {
				Some(value) => Ok(vec![vec![value.to_string()]]),
				None => Err("DNS lookup failed".into()),
			}
		}
	}

	type Respond = Box<dyn Fn(&str) -> (u16, String) + Send + Sync>;

	/// A pinned transport stub that records the requests it was asked for.
	struct StubTransport {
		respond: Respond,
		calls: Mutex<Vec<PinnedRequest>>,
	}

	fn transport(respond: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> StubTransport {
		StubTransport {
			respond: Box::new(respond),
			calls: Mutex::default(),
		}
	}

	impl StubTransport {
		fn urls(&self) -> Vec<String> {
			self.calls
				.lock()
				.unwrap()
				.iter()
				.map(|c| c.url.clone())
				.collect()
		}
	}

	impl Transport for StubTransport {
		async fn send(&self, input: PinnedRequest) -> Result<PinnedResponse, PinnedError> {
			let (status, body) = (self.respond)(&input.url);
			self.calls.lock().unwrap().push(input);
			Ok(PinnedResponse {
				status,
				headers: Vec::new(),
				body_bytes: body.clone().into_bytes(),
				body,
				truncated: false,
				duration_ms: 1,
				remote_addr: None,
			})
		}
	}

	fn godaddy_settings() -> Value {
		json!({
			"providerId": "godaddy.com",
			"providerName": "GoDaddy",
			"urlSyncUX": "https://connect.godaddy.com",
			"urlAPI": "https://api.domainconnect.godaddy.com",
		})
	}

	#[tokio::test]
	async fn resolve_dc_host_returns_the_api_host_name() {
		assert_eq!(
			resolve_dc_host(&resolver(), "example.com").await.as_deref(),
			Some("api.domainconnect.godaddy.com")
		);
	}

	#[tokio::test]
	async fn resolve_dc_host_keeps_a_provider_path() {
		assert_eq!(
			resolve_dc_host(&resolver(), "cf.example").await.as_deref(),
			Some("api.cloudflare.com/client/v4/dns/domainconnect")
		);
	}

	#[tokio::test]
	async fn resolve_dc_host_is_none_when_dns_fails() {
		assert_eq!(
			resolve_dc_host(&resolver(), "invalid-domain.com").await,
			None
		);
	}

	#[tokio::test]
	async fn resolve_dc_host_ignores_ip_literals_and_ports() {
		assert_eq!(resolve_dc_host(&resolver(), "internal.example").await, None);
		assert_eq!(resolve_dc_host(&resolver(), "port.example").await, None);
	}

	#[tokio::test]
	async fn fetch_dc_settings_fetches_and_parses_the_settings() {
		let body = godaddy_settings().to_string();
		let t = transport(move |_| (200, body.clone()));
		let settings = fetch_dc_settings(&t, "api.domainconnect.godaddy.com", "example.com")
			.await
			.expect("settings");
		assert_eq!(settings.provider_id, "godaddy.com");
		assert_eq!(
			settings.url_sync_ux.as_deref(),
			Some("https://connect.godaddy.com")
		);
		let calls = t.calls.lock().unwrap();
		assert_eq!(
			calls[0].url,
			"https://api.domainconnect.godaddy.com/v2/example.com/settings"
		);
		// Only through the pinned client, on 443, never to private addresses.
		assert!(matches!(calls[0].allowed_ports, AllowedPorts::Only([443])));
		assert!(!calls[0].allow_private);
		assert_eq!(calls[0].max_bytes, 64 * 1024);
		assert_eq!(calls[0].timeout, Duration::from_secs(10));
	}

	#[tokio::test]
	async fn check_template_support_is_true_on_200() {
		let t = transport(|_| (200, String::new()));
		assert!(
			check_template_support(
				&t,
				"https://api.domainconnect.godaddy.com",
				"reloop.sh",
				"email-setup"
			)
			.await
		);
		assert_eq!(
			t.urls(),
			[
				"https://api.domainconnect.godaddy.com/v2/domainTemplates/providers/reloop.sh/services/email-setup"
			]
		);
		let t = transport(|_| (404, String::new()));
		assert!(
			!check_template_support(&t, "https://a.example.com", "reloop.sh", "email-setup").await
		);
	}

	#[test]
	fn rejects_unsafe_txt_values() {
		for bad in [
			"127.0.0.1",
			"[::1]",
			"localhost",
			"host.example:8443",
			"user@host.example",
			"http://host.example",
			"host.example/path?x=1",
		] {
			assert!(parse_dc_host(bad).is_none(), "{bad}");
		}
	}

	#[test]
	fn rejects_provider_urls_off_site_off_port_non_https_or_with_ips() {
		let base = parse_dc_host("api.domainconnect.godaddy.com").expect("fixture");
		for bad in [
			json!("http://api.godaddy.com"),
			json!("https://api.godaddy.com:8443"),
			json!("https://169.254.169.254/latest/meta-data"),
			json!("https://internal.reloop.sh"),
			json!("https://user:pw@api.godaddy.com"),
			json!("https://api.godaddy.com/?next=https://evil.example"),
			json!("file:///etc/passwd"),
			json!(42),
		] {
			assert_eq!(vet_provider_url(Some(&bad), &base), None, "{bad}");
		}
		assert_eq!(
			vet_provider_url(Some(&json!("https://dcc.godaddy.com/manage/")), &base).as_deref(),
			Some("https://dcc.godaddy.com/manage")
		);
	}

	#[tokio::test]
	async fn never_fetches_an_off_site_url_api() {
		let mut settings = godaddy_settings();
		settings["urlAPI"] = json!("https://internal-admin.reloop.sh");
		let body = settings.to_string();
		let t = transport(move |url| {
			if url.ends_with("/settings") {
				(200, body.clone())
			} else {
				(200, String::new())
			}
		});
		let result =
			discover_domain_connect(&resolver(), &t, "example.com", "reloop.sh", "email-setup")
				.await;
		assert!(!result.supported);
		assert_eq!(
			t.urls(),
			["https://api.domainconnect.godaddy.com/v2/example.com/settings"]
		);
	}

	#[tokio::test]
	async fn drops_an_off_site_url_sync_ux() {
		let mut settings = godaddy_settings();
		settings["urlSyncUX"] = json!("https://evil.example/phish");
		let body = settings.to_string();
		let t = transport(move |_| (200, body.clone()));
		let result =
			discover_domain_connect(&resolver(), &t, "example.com", "reloop.sh", "email-setup")
				.await;
		assert!(!result.supported);
		assert_eq!(result.url_sync_ux, None);
	}

	#[tokio::test]
	async fn full_discovery() {
		let body = godaddy_settings().to_string();
		let t = transport(move |url| {
			if url.ends_with("/settings") {
				(200, body.clone())
			} else {
				(404, String::new())
			}
		});
		let result =
			discover_domain_connect(&resolver(), &t, "example.com", "reloop.sh", "email-setup")
				.await;
		assert_eq!(
			result,
			DcDiscoveryResult {
				supported: true,
				template_supported: false,
				provider: Some(DcProvider {
					id: "godaddy.com".into(),
					name: "GoDaddy".into(),
					display_name: "GoDaddy".into(),
				}),
				url_sync_ux: Some("https://connect.godaddy.com".into()),
				url_api: Some("https://api.domainconnect.godaddy.com".into()),
				error: Some(
					"DNS provider supports Domain Connect but has not onboarded the Reloop template yet"
						.into()
				),
			}
		);
		let result = discover_domain_connect(&resolver(), &t, "nothing.example", "a", "b").await;
		assert_eq!(
			result.error.as_deref(),
			Some("DNS provider does not support Domain Connect")
		);
	}

	#[test]
	fn helpers_match_javascript() {
		assert_eq!(
			encode_uri_component("a b/c?é*'()"),
			"a%20b%2Fc%3F%C3%A9*'()"
		);
		assert_eq!(js_string(&json!(5)), "5");
		assert_eq!(js_string(&json!(true)), "true");
		assert_eq!(js_string(&json!({"a": 1})), "[object Object]");
		assert_eq!(js_string(&json!([1, null, "x"])), "1,,x");
		assert_eq!(js_string_or_empty(Some(&Value::Null)), "");
		assert_eq!(site_of("dash.cloudflare.com"), "cloudflare.com");
		assert_eq!(site_of("api.example.co.uk"), "example.co.uk");
		assert_eq!(site_of("localhost"), "localhost");
		assert!(is_public_hostname("API.Example.com"));
		assert!(!is_public_hostname("-a.example.com"));
		assert!(!is_public_hostname("a.example.c0m"));
	}
}
