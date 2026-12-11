//! RDAP lookups (`domain-age.service.ts`, `rdap-registry-catalog.ts`).
//!
//! Every request goes through the pinned client: HTTPS on 443, public
//! addresses only, a 512 KB body cap (the TS cap), no automatic redirects
//! (each hop is checked again as a new request, at most 2 hops). Endpoints
//! are tried in the TS order with early exit, under one total deadline of
//! 7.5 s instead of 4 s per endpoint. The IANA bootstrap is cached for 24 h
//! (a failed load for 5 minutes, so a dead IANA doesn't slow every request).

use std::{
	collections::HashMap,
	sync::{Arc, LazyLock},
	time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use reloop_dns::filter::is_blocked_hostname;
use reloop_webhook_delivery::http::PinnedRequest;
use reqwest::Url;
use serde_json::Value;
use tokio::sync::Mutex;

use crate::routes::tools::{
	bimi_check::fetch::{Transport, tool_request},
	lookalike_watch::psl,
	spam_check::js,
};

const RDAP_TIMEOUT: Duration = Duration::from_secs(4);
const RDAP_TOTAL: Duration = Duration::from_millis(7500);
const RDAP_MAX_BYTES: usize = 512 * 1024;
const RDAP_MAX_REDIRECTS: usize = 2;
const BOOTSTRAP_URL: &str = "https://data.iana.org/rdap/dns.json";
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(4);
const BOOTSTRAP_MAX_BYTES: usize = 1024 * 1024;
const BOOTSTRAP_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const BOOTSTRAP_RETRY: Duration = Duration::from_secs(5 * 60);
const USER_AGENT: &str = "Reloop-Domain-Age-Checker/1.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupStatus {
	Found,
	NotFound,
	NoRdapService,
	Error,
}

/// `ParsedRdapResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRdap {
	pub status_kind: LookupStatus,
	pub created_at: Option<String>,
	pub expires_at: Option<String>,
	pub updated_at: Option<String>,
	pub status: Vec<String>,
	pub registrar: Option<String>,
	pub nameservers: Vec<String>,
}

impl ParsedRdap {
	pub fn empty(status_kind: LookupStatus) -> Self {
		Self {
			status_kind,
			created_at: None,
			expires_at: None,
			updated_at: None,
			status: Vec::new(),
			registrar: None,
			nameservers: Vec::new(),
		}
	}
}

/// Authoritative RDAP bases for TLDs IANA's bootstrap and rdap.org often
/// miss (`RDAP_REGISTRY_BASES`).
const IDENTITY_DIGITAL: &str = "https://rdap.identitydigital.services/rdap/domain/";
const COCCA: &str = "https://rdap.coccaregistry.org/domain/";
const AFNIC: &str = "https://rdap.nic.fr/domain/";

fn catalog_base(tld: &str) -> Option<String> {
	let base = match tld {
		"ac" | "ag" | "au" | "bz" | "gi" | "io" | "lc" | "me" | "mn" | "mu" | "pr" | "sc"
		| "sh" | "vc" => IDENTITY_DIGITAL,
		"af" | "gy" | "hn" | "ht" | "ki" | "ms" | "nf" | "sb" | "tl" => COCCA,
		"bh" | "fm" | "fo" | "gd" | "pw" | "vg" => {
			return Some(format!("https://rdap.centralnic.com/{tld}/domain/"));
		}
		"fr" => AFNIC,
		"pm" => "https://rdap.nic.pm/domain/",
		"re" => "https://rdap.nic.re/domain/",
		"tf" => "https://rdap.nic.tf/domain/",
		"wf" => "https://rdap.nic.wf/domain/",
		"yt" => "https://rdap.nic.yt/domain/",
		"ad" => "https://rdap.nic.ad/domain/",
		"ai" => "https://rdap.whois.ai/domain/",
		"ar" => "https://rdap.nic.ar/domain/",
		"br" => "https://rdap.registro.br/domain/",
		"bw" => "https://rdap.nic.net.bw/domain/",
		"ca" => "https://rdap.ca.fury.ca/domain/",
		"cc" => "https://tld-rdap.verisign.com/cc/v1/domain/",
		"ch" => "https://rdap.nic.ch/domain/",
		"ci" => "https://rdap.nic.ci/domain/",
		"co" => "https://rdap.registry.co/co/domain/",
		"cr" => "https://rdap.nic.cr/domain/",
		"cv" => "https://rdap.nic.cv/domain/",
		"cx" => "https://rdap.nic.cx/domain/",
		"cz" => "https://rdap.nic.cz/domain/",
		"de" => "https://rdap.denic.de/domain/",
		"dm" => "https://rdap.dmdomains.dm/rdap/domain/",
		"ec" => "https://rdap.registry.ec/domain/",
		"fi" => "https://rdap.fi/rdap/rdap/domain/",
		"ga" => "https://rdap.nic.ga/domain/",
		"gs" => "https://rdap.nic.gs/domain/",
		"id" => "https://rdap.pandi.id/rdap/domain/",
		"in" => "https://rdap.registry.in/domain/",
		"is" => "https://rdap.isnic.is/domain/",
		"ke" => "https://rdap.kenic.or.ke/domain/",
		"ky" => "https://whois.kyregistry.ky/rdap/domain/",
		"kz" => "https://rdap.nic.kz/domain/",
		"lb" => "https://rdap.lbdr.org.lb/domain/",
		"li" => "https://rdap.nic.li/domain/",
		"mr" => "https://rdap.nic.mr/domain/",
		"mz" => "https://rdap.nic.mz/domain/",
		"nl" => "https://rdap.sidn.nl/domain/",
		"no" => "https://rdap.norid.no/domain/",
		"om" => "https://rdap.registry.om/domain/",
		"pn" => "https://rdap.nominet.uk/pn/domain/",
		"ru" => "https://cctld.ru/tci-ripn-rdap/domain/",
		"sd" => "https://rdap.nic.sd/domain/",
		"sg" => "https://rdap.sgnic.sg/rdap/domain/",
		"si" => "https://rdap.register.si/domain/",
		"sn" => "https://rdap.nic.sn/domain/",
		"so" => "https://rdap.nic.so/domain/",
		"ss" => "https://rdap.nic.ss/domain/",
		"td" => "https://rdap.nic.td/domain/",
		"th" => "https://rdap.thains.co.th/domain/",
		"to" => "https://rdap.tonicregistry.to/rdap/domain/",
		"tv" => "https://rdap.nic.tv/domain/",
		"tz" => "https://whois.tznic.or.tz/rdap/domain/",
		"ua" => "https://rdap.hostmaster.ua/domain/",
		"uk" => "https://rdap.nominet.uk/uk/domain/",
		"us" => "https://rdap.nic.us/domain/",
		"uz" => "https://rdap.cctld.uz/domain/",
		"ve" => "https://rdap.nic.ve/rdap/domain/",
		"vi" => "https://rdap.nic.vi/domain/",
		"ws" => "https://rdap.website.ws/domain/",
		"zm" => "https://rdap.nic.zm/domain/",
		_ => return None,
	};
	Some(base.to_string())
}

/// `encodeURIComponent`.
fn encode_component(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	for byte in text.bytes() {
		if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
			out.push(byte as char);
		} else {
			out.push_str(&format!("%{byte:02X}"));
		}
	}
	out
}

/// `joinRdapDomainUrl`.
pub fn join_domain_url(base: &str, domain: &str) -> String {
	let trimmed = js::trim(base).trim_end_matches('/');
	let encoded = encode_component(&domain.to_lowercase());
	let ends_with_domain = trimmed.len() >= 7
		&& trimmed.is_char_boundary(trimmed.len() - 7)
		&& trimmed[trimmed.len() - 7..].eq_ignore_ascii_case("/domain");
	if ends_with_domain {
		format!("{trimmed}/{encoded}")
	} else {
		format!("{trimmed}/domain/{encoded}")
	}
}

/// `rdapTldCandidates`: the public suffix (`co.uk`), then the last label.
pub fn tld_candidates(registrable_domain: &str) -> Vec<String> {
	let domain = registrable_domain.to_lowercase();
	let last = domain.rsplit('.').next().unwrap_or("").to_string();
	let suffix = psl::public_suffix(&domain)
		.filter(|s| !s.is_empty())
		.unwrap_or_else(|| last.clone())
		.to_lowercase()
		.trim_start_matches('.')
		.to_string();
	let last = if last.is_empty() {
		suffix.clone()
	} else {
		last
	};
	let mut out: Vec<String> = Vec::new();
	for label in [suffix, last] {
		if !label.is_empty() && !out.contains(&label) {
			out.push(label);
		}
	}
	out
}

/// `rdapEndpointsForDomain`.
pub fn endpoints(registrable_domain: &str, bootstrap: &HashMap<String, String>) -> Vec<String> {
	let domain = registrable_domain.to_lowercase();
	let candidates = tld_candidates(&domain);
	let mut urls: Vec<String> = Vec::new();
	let push = |urls: &mut Vec<String>, base: Option<String>| {
		if let Some(base) = base {
			let url = join_domain_url(&base, &domain);
			if !urls.contains(&url) {
				urls.push(url);
			}
		}
	};
	push(
		&mut urls,
		candidates.iter().find_map(|tld| catalog_base(tld)),
	);
	push(
		&mut urls,
		candidates
			.iter()
			.find_map(|tld| bootstrap.get(tld).cloned()),
	);
	if urls.is_empty() {
		push(
			&mut urls,
			candidates
				.last()
				.filter(|tld| !tld.contains('.'))
				.map(|tld| format!("https://rdap.nic.{tld}/")),
		);
	}
	push(&mut urls, Some("https://rdap.org/".into()));
	urls
}

/// `parseIanaRdapBootstrap`.
pub fn parse_bootstrap(data: &Value) -> HashMap<String, String> {
	let mut map = HashMap::new();
	for service in data
		.get("services")
		.and_then(Value::as_array)
		.into_iter()
		.flatten()
	{
		let Some(base) = service
			.get(1)
			.and_then(|urls| urls.get(0))
			.and_then(Value::as_str)
			.filter(|b| !b.is_empty())
		else {
			continue;
		};
		for tld in service
			.get(0)
			.and_then(Value::as_array)
			.into_iter()
			.flatten()
			.filter_map(Value::as_str)
		{
			map.insert(tld.to_lowercase(), base.to_string());
		}
	}
	map
}

/// JS truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
	match value {
		Value::Null => false,
		Value::Bool(b) => *b,
		Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
		Value::String(s) => !s.is_empty(),
		Value::Array(_) | Value::Object(_) => true,
	}
}

/// `String(value)`.
fn js_string(value: &Value) -> String {
	match value {
		Value::Null => "null".into(),
		Value::Bool(b) => b.to_string(),
		Value::Number(n) => js::number_to_string(n.as_f64().unwrap_or(0.0)),
		Value::String(s) => s.clone(),
		Value::Array(items) => items
			.iter()
			.map(|item| {
				if item.is_null() {
					String::new()
				} else {
					js_string(item)
				}
			})
			.collect::<Vec<_>>()
			.join(","),
		Value::Object(_) => "[object Object]".into(),
	}
}

/// `value[index]` for arrays, objects (key `"index"`) and strings.
fn js_index(value: &Value, index: usize) -> Option<Value> {
	match value {
		Value::Array(items) => items.get(index).cloned(),
		Value::Object(map) => map.get(&index.to_string()).cloned(),
		Value::String(s) => s
			.encode_utf16()
			.nth(index)
			.map(|unit| Value::String(String::from_utf16_lossy(&[unit]))),
		_ => None,
	}
}

/// A property read that throws on `null` (a JS `TypeError`).
fn prop<'a>(value: &'a Value, key: &str) -> Result<Option<&'a Value>, ()> {
	match value {
		Value::Null => Err(()),
		Value::Object(map) => Ok(map.get(key)),
		_ => Ok(None),
	}
}

/// `Date.parse` for the forms RDAP servers use (ISO 8601 / RFC 3339, also
/// with a space separator or no offset, which JS reads as local time: UTC
/// in our containers; RFC 2822). `None` is an invalid date.
pub fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
	let text = js::trim(text);
	if let Ok(date) = DateTime::parse_from_rfc3339(text) {
		return Some(date.with_timezone(&Utc));
	}
	let spaced = text.replacen(' ', "T", 1);
	for candidate in [text, spaced.as_str()] {
		for format in [
			"%Y-%m-%dT%H:%M:%S%.f%:z",
			"%Y-%m-%dT%H:%M%:z",
			"%Y-%m-%dT%H:%M:%S%.f%#z",
		] {
			if let Ok(date) = DateTime::parse_from_str(candidate, format) {
				return Some(date.with_timezone(&Utc));
			}
		}
		// No offset: JS reads it as local time, which is UTC in our containers.
		let bare = candidate.strip_suffix(['Z', 'z']).unwrap_or(candidate);
		for format in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
			if let Ok(naive) = NaiveDateTime::parse_from_str(bare, format) {
				return Some(Utc.from_utc_datetime(&naive));
			}
		}
	}
	if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
		return date.and_hms_opt(0, 0, 0).map(|d| Utc.from_utc_datetime(&d));
	}
	if let Ok(date) = DateTime::parse_from_rfc2822(text) {
		return Some(date.with_timezone(&Utc));
	}
	None
}

/// `new Date(x).toISOString()`; `Err` where JS throws (invalid date).
fn iso_from(value: &Value) -> Result<String, ()> {
	let date = match value {
		Value::String(s) => parse_js_date(s).ok_or(())?,
		Value::Number(n) => {
			let ms = n.as_f64().ok_or(())?;
			if !ms.is_finite() {
				return Err(());
			}
			DateTime::from_timestamp_millis(ms.trunc() as i64).ok_or(())?
		}
		Value::Bool(true) => DateTime::from_timestamp_millis(1).ok_or(())?,
		_ => return Err(()),
	};
	Ok(iso(date))
}

/// `Date#toISOString` (millisecond precision, `Z`).
pub fn iso(date: DateTime<Utc>) -> String {
	date.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `parseRdapResponse`. `Err` is a JS exception (a `null` element, an
/// unparseable date): the TS caller turned those into an `error` lookup.
pub fn parse_response(data: &Value) -> Result<ParsedRdap, ()> {
	if !truthy(data) || !matches!(data, Value::Object(_) | Value::Array(_)) {
		return Ok(ParsedRdap::empty(LookupStatus::NotFound));
	}
	let mut parsed = ParsedRdap::empty(LookupStatus::Found);

	if let Some(Value::Array(events)) = prop(data, "events")? {
		for event in events {
			let action = prop(event, "eventAction")?;
			let date = prop(event, "eventDate")?.filter(|d| truthy(d));
			let action = action.and_then(Value::as_str);
			let Some(date) = date else {
				continue;
			};
			match action {
				Some("registration") => parsed.created_at = Some(iso_from(date)?),
				Some("expiration" | "registrar expiration") => {
					parsed.expires_at = Some(iso_from(date)?);
				}
				Some("last changed") => parsed.updated_at = Some(iso_from(date)?),
				_ => {}
			}
		}
	}

	if let Some(Value::Array(status)) = prop(data, "status")? {
		parsed.status = status.iter().map(js_string).collect();
	}

	if let Some(Value::Array(entities)) = prop(data, "entities")? {
		let mut registrar: Option<String> = None;
		for entity in entities {
			let is_registrar = matches!(
				prop(entity, "roles")?,
				Some(Value::Array(roles)) if roles.iter().any(|r| r.as_str() == Some("registrar"))
			);
			if !is_registrar {
				continue;
			}
			if let Some(Value::Array(vcard)) = prop(entity, "vcardArray")?
				&& let Some(items) = vcard.get(1).filter(|v| truthy(v))
			{
				let items: Vec<Value> = match items {
					Value::Array(items) => items.clone(),
					Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
					// Not iterable: a TypeError in TS.
					_ => return Err(()),
				};
				for item in &items {
					if item.is_null() {
						return Err(());
					}
					let tag = js_index(item, 0);
					if matches!(tag.as_ref().and_then(Value::as_str), Some("fn" | "org")) {
						let value = js_index(item, 3).filter(truthy);
						registrar = Some(value.map(|v| js_string(&v)).unwrap_or_default());
						break;
					}
				}
			}
			if registrar.as_deref().is_none_or(str::is_empty)
				&& let Some(handle) = prop(entity, "handle")?.filter(|h| truthy(h))
			{
				registrar = Some(js_string(handle));
			}
			if registrar.as_deref().is_some_and(|r| !r.is_empty()) {
				break;
			}
		}
		parsed.registrar = registrar;
	}

	if let Some(Value::Array(nameservers)) = prop(data, "nameservers")? {
		for ns in nameservers {
			if let Some(name) = prop(ns, "ldhName")?.filter(|n| truthy(n)) {
				parsed.nameservers.push(js_string(name).to_lowercase());
			}
		}
	}
	Ok(parsed)
}

/// `classifyRdapHttp`.
pub fn classify(status: u16, body: &Value) -> ParsedRdap {
	if status == 200 {
		return parse_response(body).unwrap_or_else(|()| ParsedRdap::empty(LookupStatus::Error));
	}
	let title = body.get("title").and_then(Value::as_str).unwrap_or("");
	if status == 404
		&& title
			.to_lowercase()
			.contains("no rdap service is available")
	{
		return ParsedRdap::empty(LookupStatus::NoRdapService);
	}
	if status == 404 {
		return ParsedRdap::empty(LookupStatus::NotFound);
	}
	ParsedRdap::empty(LookupStatus::Error)
}

fn rdap_request(url: &str, timeout: Duration) -> PinnedRequest {
	let mut request = tool_request(url, timeout, RDAP_MAX_BYTES);
	request.headers = vec![
		(
			"accept".into(),
			"application/rdap+json, application/json".into(),
		),
		("user-agent".into(), USER_AGENT.into()),
	];
	request
}

/// `fetchRdapUrl`: one endpoint, redirects followed by hand and checked
/// again, within `deadline`.
pub async fn fetch_url<T: Transport>(
	transport: &T,
	rdap_url: &str,
	deadline: Instant,
) -> ParsedRdap {
	let mut url = rdap_url.to_string();
	for _ in 0..=RDAP_MAX_REDIRECTS {
		let Ok(parsed) = Url::parse(&url) else {
			return ParsedRdap::empty(LookupStatus::Error);
		};
		if parsed.scheme() != "https"
			|| parsed.port().is_some_and(|port| port != 443)
			|| is_blocked_hostname(parsed.host_str().unwrap_or(""))
		{
			return ParsedRdap::empty(LookupStatus::Error);
		}
		let remaining = deadline.saturating_duration_since(Instant::now());
		if remaining.is_zero() {
			return ParsedRdap::empty(LookupStatus::Error);
		}
		let response = match transport
			.send(rdap_request(parsed.as_str(), remaining.min(RDAP_TIMEOUT)))
			.await
		{
			Ok(response) => response,
			Err(error) => {
				tracing::debug!(kind = error.kind.as_str(), "RDAP request failed");
				return ParsedRdap::empty(LookupStatus::Error);
			}
		};
		let location = response
			.headers
			.iter()
			.find(|(name, _)| name == "location")
			.map(|(_, value)| value.as_str())
			.filter(|l| !l.is_empty());
		if [301, 302, 303, 307, 308].contains(&response.status)
			&& let Some(location) = location
		{
			match parsed.join(location) {
				Ok(next) => {
					url = next.to_string();
					continue;
				}
				Err(_) => return ParsedRdap::empty(LookupStatus::Error),
			}
		}
		let body: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
		return classify(response.status, &body);
	}
	ParsedRdap::empty(LookupStatus::Error)
}

/// `fetchRdapForDomain`: endpoints in order; the first `found` wins, else
/// a `not_found`, else the last failure.
pub async fn fetch_for_domain<T: Transport>(
	transport: &T,
	registrable_domain: &str,
	bootstrap: &HashMap<String, String>,
) -> ParsedRdap {
	let deadline = Instant::now() + RDAP_TOTAL;
	let mut not_found = None;
	let mut fallback = ParsedRdap::empty(LookupStatus::Error);
	for url in endpoints(registrable_domain, bootstrap) {
		if Instant::now() >= deadline {
			break;
		}
		let result = fetch_url(transport, &url, deadline).await;
		match result.status_kind {
			LookupStatus::Found => return result,
			LookupStatus::NotFound => not_found = Some(result),
			_ => fallback = result,
		}
	}
	not_found.unwrap_or(fallback)
}

struct BootstrapCache {
	loaded_at: Option<Instant>,
	failed_at: Option<Instant>,
	map: Arc<HashMap<String, String>>,
}

static BOOTSTRAP: LazyLock<Mutex<BootstrapCache>> = LazyLock::new(|| {
	Mutex::new(BootstrapCache {
		loaded_at: None,
		failed_at: None,
		map: Arc::default(),
	})
});

/// `loadIanaRdapBootstrap`: the TLD → RDAP base map, cached 24 h. One load
/// at a time; a failure keeps the previous map (or none) and is retried
/// after 5 minutes.
pub async fn load_bootstrap<T: Transport>(transport: &T) -> Arc<HashMap<String, String>> {
	let mut cache = BOOTSTRAP.lock().await;
	let fresh = cache
		.loaded_at
		.is_some_and(|at| at.elapsed() < BOOTSTRAP_TTL);
	let backing_off = cache
		.failed_at
		.is_some_and(|at| at.elapsed() < BOOTSTRAP_RETRY);
	if fresh || backing_off {
		return cache.map.clone();
	}
	let mut request = tool_request(BOOTSTRAP_URL, BOOTSTRAP_TIMEOUT, BOOTSTRAP_MAX_BYTES);
	request.headers = vec![
		("accept".into(), "application/json".into()),
		("user-agent".into(), USER_AGENT.into()),
	];
	let loaded = match transport.send(request).await {
		Ok(response) if (200..300).contains(&response.status) => {
			serde_json::from_slice::<Value>(&response.body_bytes)
				.ok()
				.map(|data| parse_bootstrap(&data))
		}
		_ => None,
	};
	match loaded {
		Some(map) => {
			cache.map = Arc::new(map);
			cache.loaded_at = Some(Instant::now());
			cache.failed_at = None;
		}
		None => {
			tracing::warn!("Could not load the IANA RDAP bootstrap");
			cache.failed_at = Some(Instant::now());
		}
	}
	cache.map.clone()
}

#[cfg(test)]
mod tests {
	use reloop_webhook_delivery::http::ErrorKind;
	use serde_json::json;

	use super::*;
	use crate::routes::tools::bimi_check::fetch::tests::{FakeTransport, error, response};

	#[test]
	fn endpoint_order_matches_ts() {
		let mut bootstrap = HashMap::new();
		bootstrap.insert(
			"com".to_string(),
			"https://rdap.verisign.com/com/v1/".to_string(),
		);
		bootstrap.insert("io".to_string(), "https://rdap.nic.io/".to_string());
		assert_eq!(
			endpoints("Example.com", &bootstrap),
			[
				"https://rdap.verisign.com/com/v1/domain/example.com",
				"https://rdap.org/domain/example.com"
			]
		);
		assert_eq!(
			endpoints("reloop.sh", &HashMap::new()),
			[
				"https://rdap.identitydigital.services/rdap/domain/reloop.sh",
				"https://rdap.org/domain/reloop.sh"
			]
		);
		assert_eq!(
			endpoints("example.co.uk", &HashMap::new()),
			[
				"https://rdap.nominet.uk/uk/domain/example.co.uk",
				"https://rdap.org/domain/example.co.uk"
			]
		);
		assert_eq!(
			endpoints("example.zzz", &HashMap::new()),
			[
				"https://rdap.nic.zzz/domain/example.zzz",
				"https://rdap.org/domain/example.zzz"
			]
		);
		assert_eq!(tld_candidates("example.co.uk"), ["co.uk", "uk"]);
		assert_eq!(
			join_domain_url(" https://x/DOMAIN// ", "A.com"),
			"https://x/DOMAIN/a.com"
		);
		assert_eq!(
			join_domain_url("https://x/", "a b"),
			"https://x/domain/a%20b"
		);
	}

	#[test]
	fn bootstrap_parsing() {
		let data = json!({"services": [[["COM", "net"], ["https://a/", "https://b/"]], [["org"], []], "junk"]});
		let map = parse_bootstrap(&data);
		assert_eq!(map.get("com").map(String::as_str), Some("https://a/"));
		assert_eq!(map.get("net").map(String::as_str), Some("https://a/"));
		assert!(!map.contains_key("org"));
	}

	#[test]
	fn dates_like_js() {
		for (input, want) in [
			("2020-01-02T03:04:05Z", "2020-01-02T03:04:05.000Z"),
			("2020-01-02T03:04:05.123456Z", "2020-01-02T03:04:05.123Z"),
			("2020-01-02T03:04:05+02:00", "2020-01-02T01:04:05.000Z"),
			("2020-01-02", "2020-01-02T00:00:00.000Z"),
			("2020-01-02 03:04:05", "2020-01-02T03:04:05.000Z"),
			("2020-01-02T03:04:05", "2020-01-02T03:04:05.000Z"),
		] {
			assert_eq!(
				parse_js_date(input).map(iso).as_deref(),
				Some(want),
				"{input}"
			);
		}
		assert!(parse_js_date("not a date").is_none());
		assert_eq!(iso_from(&json!(1000)).unwrap(), "1970-01-01T00:00:01.000Z");
	}

	#[test]
	fn parses_rdap_like_ts() {
		let data = json!({
			"events": [
				{"eventAction": "registration", "eventDate": "1997-09-15T04:00:00Z"},
				{"eventAction": "expiration", "eventDate": "2028-09-14T04:00:00Z"},
				{"eventAction": "last changed", "eventDate": "2019-09-09T15:39:04Z"},
				{"eventAction": "registration"},
				7
			],
			"status": ["client delete prohibited", 3, null, {"a": 1}],
			"entities": [
				"x",
				{"roles": ["technical"], "handle": "T"},
				{"roles": ["registrar"], "handle": "292", "vcardArray": ["vcard", [["version", {}, "text", "4.0"], ["fn", {}, "text", "MarkMonitor Inc."]]]}
			],
			"nameservers": [{"ldhName": "NS1.GOOGLE.COM"}, {"unicodeName": "x"}, "y"]
		});
		let parsed = parse_response(&data).unwrap();
		assert_eq!(parsed.status_kind, LookupStatus::Found);
		assert_eq!(
			parsed.created_at.as_deref(),
			Some("1997-09-15T04:00:00.000Z")
		);
		assert_eq!(
			parsed.expires_at.as_deref(),
			Some("2028-09-14T04:00:00.000Z")
		);
		assert_eq!(
			parsed.updated_at.as_deref(),
			Some("2019-09-09T15:39:04.000Z")
		);
		assert_eq!(
			parsed.status,
			["client delete prohibited", "3", "null", "[object Object]"]
		);
		assert_eq!(parsed.registrar.as_deref(), Some("MarkMonitor Inc."));
		assert_eq!(parsed.nameservers, ["ns1.google.com"]);

		// Handle fallback, and an empty fn that stays "" without a handle.
		let handle = json!({"entities": [{"roles": ["registrar"], "handle": "146"}]});
		assert_eq!(
			parse_response(&handle).unwrap().registrar.as_deref(),
			Some("146")
		);
		let empty = json!({"entities": [{"roles": ["registrar"], "vcardArray": ["vcard", [["fn", {}, "text", ""]]]}]});
		assert_eq!(
			parse_response(&empty).unwrap().registrar.as_deref(),
			Some("")
		);

		// What threw in TS is an error lookup.
		assert!(parse_response(&json!({"events": [null]})).is_err());
		assert!(
			parse_response(
				&json!({"events": [{"eventAction": "registration", "eventDate": "garbage"}]})
			)
			.is_err()
		);
		assert!(parse_response(&json!({"nameservers": [null]})).is_err());
		assert_eq!(
			classify(200, &json!({"events": [null]})).status_kind,
			LookupStatus::Error
		);

		// Not an object: not found.
		assert_eq!(
			parse_response(&Value::Null).unwrap().status_kind,
			LookupStatus::NotFound
		);
		assert_eq!(
			parse_response(&json!("x")).unwrap().status_kind,
			LookupStatus::NotFound
		);
		assert_eq!(
			parse_response(&json!([])).unwrap().status_kind,
			LookupStatus::Found
		);
	}

	#[test]
	fn classifies_http_statuses() {
		assert_eq!(
			classify(
				404,
				&json!({"title": "No RDAP service is available for this TLD"})
			)
			.status_kind,
			LookupStatus::NoRdapService
		);
		assert_eq!(
			classify(404, &Value::Null).status_kind,
			LookupStatus::NotFound
		);
		assert_eq!(classify(429, &Value::Null).status_kind, LookupStatus::Error);
		assert_eq!(
			classify(200, &Value::Null).status_kind,
			LookupStatus::NotFound
		);
	}

	#[tokio::test]
	async fn follows_redirects_by_hand_and_rechecks_them() {
		let mut transport = FakeTransport::default();
		transport.responses.insert(
			"https://rdap.org/domain/example.com".into(),
			Ok(response(
				302,
				&[(
					"location",
					"https://rdap.verisign.com/com/v1/domain/example.com",
				)],
				"",
			)),
		);
		transport.responses.insert(
			"https://rdap.verisign.com/com/v1/domain/example.com".into(),
			Ok(response(
				200,
				&[],
				r#"{"events":[{"eventAction":"registration","eventDate":"1995-08-14T04:00:00Z"}]}"#,
			)),
		);
		let deadline = Instant::now() + RDAP_TOTAL;
		let result = fetch_url(&transport, "https://rdap.org/domain/example.com", deadline).await;
		assert_eq!(
			result.created_at.as_deref(),
			Some("1995-08-14T04:00:00.000Z")
		);
		{
			let requests = transport.requests.lock().unwrap();
			assert_eq!(requests.len(), 2);
			assert!(
				requests
					.iter()
					.all(|r| !r.allow_private && r.max_bytes == RDAP_MAX_BYTES)
			);
		}

		// A hop to an internal host or another port is refused.
		transport.responses.insert(
			"https://rdap.org/domain/example.com".into(),
			Ok(response(
				302,
				&[("location", "https://169.254.169.254/latest")],
				"",
			)),
		);
		assert_eq!(
			fetch_url(&transport, "https://rdap.org/domain/example.com", deadline)
				.await
				.status_kind,
			LookupStatus::Error
		);
		transport.responses.insert(
			"https://rdap.org/domain/example.com".into(),
			Ok(response(302, &[("location", "https://x.com:8443/")], "")),
		);
		assert_eq!(
			fetch_url(&transport, "https://rdap.org/domain/example.com", deadline)
				.await
				.status_kind,
			LookupStatus::Error
		);
		// A redirect loop ends after 3 requests.
		transport.responses.insert(
			"https://rdap.org/domain/example.com".into(),
			Ok(response(302, &[("location", "/domain/example.com")], "")),
		);
		let before = transport.requests.lock().unwrap().len();
		assert_eq!(
			fetch_url(&transport, "https://rdap.org/domain/example.com", deadline)
				.await
				.status_kind,
			LookupStatus::Error
		);
		assert_eq!(transport.requests.lock().unwrap().len() - before, 3);
	}

	#[tokio::test]
	async fn prefers_found_then_not_found_then_failure() {
		let mut transport = FakeTransport::default();
		transport.responses.insert(
			"https://rdap.identitydigital.services/rdap/domain/x.sh".into(),
			Err(error(ErrorKind::Timeout, "slow")),
		);
		transport.responses.insert(
			"https://rdap.org/domain/x.sh".into(),
			Ok(response(404, &[], "{}")),
		);
		let result = fetch_for_domain(&transport, "x.sh", &HashMap::new()).await;
		assert_eq!(result.status_kind, LookupStatus::NotFound);

		transport.responses.insert(
			"https://rdap.identitydigital.services/rdap/domain/x.sh".into(),
			Ok(response(200, &[], "{}")),
		);
		let before = transport.requests.lock().unwrap().len();
		let result = fetch_for_domain(&transport, "x.sh", &HashMap::new()).await;
		assert_eq!(result.status_kind, LookupStatus::Found);
		assert_eq!(
			transport.requests.lock().unwrap().len() - before,
			1,
			"stops at the first answer"
		);
	}
}
