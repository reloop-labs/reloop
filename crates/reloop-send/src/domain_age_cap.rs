//! `@reloop/db/domain-age-cap`: the new-domain daily cap
//! (`checkDomainAgeDailyCap`, `getDomainAgeDays`, `getDomainInitialDailyCap`,
//! `resolveEffectiveDailyCap`, `getDomainDailySentCount`) and the registrar
//! creation date over RDAP (`getRegistrarCreationDate`,
//! `getRegistrarAgeDays`). Shared with the domain service (get-domain,
//! create-domain, log-incoming).
//!
//! Registrable domains are [`crate::psl`] (tldts `getDomain`), endpoints
//! [`crate::rdap_registry`]. RDAP and the IANA bootstrap are fetched through
//! `reloop_webhook_delivery::http::PinnedClient` (public addresses, ports 80
//! and 443) instead of a bare `fetch`; redirects are still followed, each hop
//! checked again, up to fetch's limit of 20, under the TS deadlines (4 s per
//! RDAP endpoint, 8 s for the bootstrap). The caches are per process, as in
//! TS: the bootstrap for 24 h, registrar dates for 12 h.

use std::{
	collections::HashMap,
	net::IpAddr,
	sync::{LazyLock, Mutex},
	time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use reloop_service::billing::utc_day_start;
use reloop_webhook_delivery::http::{PinnedClient, PinnedRequest, PinnedResponse};
use reqwest::Url;
use serde_json::Value;
use sqlx::PgPool;

use crate::{
	psl,
	rdap_registry::{js_trim, rdap_endpoints_for_domain},
};

/// `DomainAgeCap`: `None` = dynamic (no age cap, defer to plan).
pub type DomainAgeCap = Option<i64>;

const DAY_MS: i64 = 1000 * 60 * 60 * 24;

/// `resolveEffectiveDailyCap`: the higher of the admin override and the age
/// band. An override only ever raises the cap; once the band is dynamic
/// there is no cap.
pub fn resolve_effective_daily_cap(
	age_cap: DomainAgeCap,
	override_cap: Option<i64>,
) -> DomainAgeCap {
	let age_cap = age_cap?;
	match override_cap {
		Some(override_cap) => Some(override_cap.max(age_cap)),
		None => Some(age_cap),
	}
}

/// `getDomainAgeDays`: whole days since `created_at` (0 when in the future).
pub fn get_domain_age_days(created_at: NaiveDateTime, now: NaiveDateTime) -> i64 {
	let ms = (now - created_at).num_milliseconds();
	if ms <= 0 {
		return 0;
	}
	ms / DAY_MS
}

/// `getDomainInitialDailyCap`: the initial daily cap per domain age band
/// (all plans), the upper bound of each band's range:
/// 0–1 day 20, 2–3 days 50, 4–7 days 100, 8–14 days 250, 15–30 days 500,
/// then dynamic.
pub fn get_domain_initial_daily_cap(age_days: i64) -> DomainAgeCap {
	if age_days <= 1 {
		return Some(20);
	}
	if age_days <= 3 {
		return Some(50);
	}
	if age_days <= 7 {
		return Some(100);
	}
	if age_days <= 14 {
		return Some(250);
	}
	if age_days <= 30 {
		return Some(500);
	}
	None
}

/// `getDomainAgeCapForDomain`.
pub fn get_domain_age_cap_for_domain(
	created_at: NaiveDateTime,
	now: NaiveDateTime,
) -> DomainAgeCap {
	get_domain_initial_daily_cap(get_domain_age_days(created_at, now))
}

/// `getDomainDailySentCount`: `email_log` rows for the domain since UTC
/// midnight.
pub async fn get_domain_daily_sent_count(
	db: &PgPool,
	domain_id: &str,
	now: NaiveDateTime,
) -> sqlx::Result<i64> {
	sqlx::query_scalar(
		"SELECT count(*)::int8 FROM email_log WHERE domain_id = $1 AND created_at >= $2",
	)
	.bind(domain_id)
	.bind(utc_day_start(now))
	.fetch_one(db)
	.await
}

// ── Registrar age via RDAP ────────────────────────────────────────────────

/// `ParsedRdapResult["lookupStatus"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupStatus {
	Found,
	NotFound,
	NoRdapService,
	Error,
}

/// `ParsedRdapResult` (`found` is `lookup_status == Found`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRdap {
	pub lookup_status: LookupStatus,
	pub created_at: Option<String>,
	pub expires_at: Option<String>,
	pub raw_status: Option<u16>,
}

/// `emptyRdap`.
fn empty_rdap(status: LookupStatus, raw_status: Option<u16>) -> ParsedRdap {
	ParsedRdap {
		lookup_status: status,
		created_at: None,
		expires_at: None,
		raw_status,
	}
}

/// `cleanDomainInput`.
pub fn clean_domain_input(input: &str) -> String {
	let lowered = js_trim(input).to_lowercase();
	let rest = lowered
		.strip_prefix("https://")
		.or_else(|| lowered.strip_prefix("http://"))
		.unwrap_or(&lowered);
	let rest = rest.split('/').next().unwrap_or("");
	let rest = rest.split('?').next().unwrap_or("");
	rest.split('#').next().unwrap_or("").to_string()
}

/// `net.isIP(text) !== 0`.
fn is_ip(text: &str) -> bool {
	text.parse::<IpAddr>().is_ok()
}

/// `toRegistrableDomain`.
pub fn to_registrable_domain(input: &str) -> Option<String> {
	let cleaned = clean_domain_input(input);
	if cleaned.is_empty() || is_ip(&cleaned) {
		return None;
	}
	Some(psl::registrable_domain(&cleaned).unwrap_or(cleaned))
}

/// A JS exception while reading an RDAP body (`TypeError` on `null`,
/// `RangeError` on an invalid date).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsThrow;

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

/// A property read: `Err` where JS throws (`null`), `None` for a missing
/// property or a primitive.
fn prop<'a>(value: &'a Value, key: &str) -> Result<Option<&'a Value>, JsThrow> {
	match value {
		Value::Null => Err(JsThrow),
		Value::Object(map) => Ok(map.get(key)),
		_ => Ok(None),
	}
}

/// `Date.parse` for the forms RDAP servers use (ISO 8601 / RFC 3339, also
/// with a space separator or no offset, read as UTC; a bare date; RFC 2822).
/// `None` is an invalid date.
pub fn parse_js_date(text: &str) -> Option<DateTime<Utc>> {
	let text = js_trim(text);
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

/// `Date#toISOString` (millisecond precision, `Z`).
fn iso(date: DateTime<Utc>) -> String {
	date.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `new Date(x).toISOString()`; `Err` where JS throws (invalid date).
fn iso_from(value: &Value) -> Result<String, JsThrow> {
	let date = match value {
		Value::String(s) => parse_js_date(s).ok_or(JsThrow)?,
		Value::Number(n) => {
			let ms = n.as_f64().ok_or(JsThrow)?;
			if !ms.is_finite() {
				return Err(JsThrow);
			}
			DateTime::from_timestamp_millis(ms.trunc() as i64).ok_or(JsThrow)?
		}
		Value::Bool(true) => DateTime::from_timestamp_millis(1).ok_or(JsThrow)?,
		_ => return Err(JsThrow),
	};
	Ok(iso(date))
}

/// `parseRdapResponse`. `Err` is a JS exception (a `null` event, an invalid
/// date), which the caller turns into an `error` lookup.
pub fn parse_rdap_response(data: &Value) -> Result<ParsedRdap, JsThrow> {
	if !truthy(data) || !matches!(data, Value::Object(_) | Value::Array(_)) {
		return Ok(empty_rdap(LookupStatus::NotFound, None));
	}
	let mut created_at = None;
	let mut expires_at = None;
	if let Some(Value::Array(events)) = prop(data, "events")? {
		for event in events {
			let action = prop(event, "eventAction")?.and_then(Value::as_str);
			if action == Some("registration")
				&& let Some(date) = prop(event, "eventDate")?.filter(|d| truthy(d))
			{
				created_at = Some(iso_from(date)?);
			}
			if matches!(action, Some("expiration" | "registrar expiration"))
				&& let Some(date) = prop(event, "eventDate")?.filter(|d| truthy(d))
			{
				expires_at = Some(iso_from(date)?);
			}
		}
	}
	Ok(ParsedRdap {
		lookup_status: LookupStatus::Found,
		created_at,
		expires_at,
		raw_status: None,
	})
}

/// `classifyRdapHttp`.
pub fn classify_rdap_http(status: u16, body: &Value) -> Result<ParsedRdap, JsThrow> {
	if status == 200 {
		return parse_rdap_response(body);
	}
	let title = match body {
		Value::Object(map) => map.get("title").and_then(Value::as_str).unwrap_or(""),
		_ => "",
	};
	if status == 404
		&& title
			.to_lowercase()
			.contains("no rdap service is available")
	{
		return Ok(empty_rdap(LookupStatus::NoRdapService, Some(404)));
	}
	if status == 404 {
		return Ok(empty_rdap(LookupStatus::NotFound, Some(404)));
	}
	Ok(empty_rdap(LookupStatus::Error, Some(status)))
}

const USER_AGENT: &str = "Reloop-Domain-Age-Cap/1.0";
/// fetch's `redirect: "follow"` limit.
const MAX_REDIRECTS: usize = 20;
const RDAP_TIMEOUT: Duration = Duration::from_secs(4);
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(8);

/// `fetch(url, { headers, signal })` with redirects followed, every hop
/// through the pinned client, all within `budget`. `None` is a rejected
/// fetch (network error, timeout, too many redirects).
async fn fetch_following(url: &str, accept: &str, budget: Duration) -> Option<PinnedResponse> {
	let deadline = Instant::now() + budget;
	let mut current = Url::parse(url).ok()?;
	for _ in 0..=MAX_REDIRECTS {
		let remaining = deadline.checked_duration_since(Instant::now())?;
		let mut request = PinnedRequest::get(current.as_str());
		request.headers = vec![
			("Accept".into(), accept.into()),
			("User-Agent".into(), USER_AGENT.into()),
		];
		request.timeout = remaining;
		// fetch follows plain-http URLs too.
		request.allow_http = true;
		let response = PinnedClient::shared().request(request).await.ok()?;
		let location = matches!(response.status, 301 | 302 | 303 | 307 | 308)
			.then(|| {
				response
					.headers
					.iter()
					.find(|(name, _)| name == "location")
					.map(|(_, value)| value.clone())
			})
			.flatten();
		match location {
			Some(location) => current = current.join(&location).ok()?,
			None => return Some(response),
		}
	}
	None
}

/// `fetchRdapUrl`.
async fn fetch_rdap_url(rdap_url: &str) -> ParsedRdap {
	let Some(response) = fetch_following(
		rdap_url,
		"application/rdap+json, application/json",
		RDAP_TIMEOUT,
	)
	.await
	else {
		return empty_rdap(LookupStatus::Error, None);
	};
	let body: Value = serde_json::from_slice(&response.body_bytes).unwrap_or(Value::Null);
	classify_rdap_http(response.status, &body).unwrap_or(empty_rdap(LookupStatus::Error, None))
}

const IANA_RDAP_BOOTSTRAP_URL: &str = "https://data.iana.org/rdap/dns.json";
const BOOTSTRAP_TTL: Duration = Duration::from_secs(24 * 60 * 60);

struct BootstrapCache {
	loaded_at: Instant,
	map: HashMap<String, String>,
}

static IANA_BOOTSTRAP_CACHE: LazyLock<Mutex<Option<BootstrapCache>>> =
	LazyLock::new(|| Mutex::new(None));

/// `parseIanaRdapBootstrap`.
pub fn parse_iana_rdap_bootstrap(data: &Value) -> HashMap<String, String> {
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

fn cached_bootstrap(fresh_only: bool) -> Option<HashMap<String, String>> {
	let cache = IANA_BOOTSTRAP_CACHE.lock().ok()?;
	let cache = cache.as_ref()?;
	(!fresh_only || cache.loaded_at.elapsed() < BOOTSTRAP_TTL).then(|| cache.map.clone())
}

/// `loadIanaRdapBootstrap`: the IANA TLD → RDAP base map, cached for 24 h;
/// a failed load returns the stale map (or an empty one) without caching.
async fn load_iana_rdap_bootstrap() -> HashMap<String, String> {
	if let Some(map) = cached_bootstrap(true) {
		return map;
	}
	let stale = || cached_bootstrap(false).unwrap_or_default();
	let Some(response) = fetch_following(
		IANA_RDAP_BOOTSTRAP_URL,
		"application/json",
		BOOTSTRAP_TIMEOUT,
	)
	.await
	else {
		return stale();
	};
	if !(200..300).contains(&response.status) {
		return stale();
	}
	let Ok(data) = serde_json::from_slice::<Value>(&response.body_bytes) else {
		return stale();
	};
	let map = parse_iana_rdap_bootstrap(&data);
	if let Ok(mut cache) = IANA_BOOTSTRAP_CACHE.lock() {
		*cache = Some(BootstrapCache {
			loaded_at: Instant::now(),
			map: map.clone(),
		});
	}
	map
}

/// `fetchRdapForDomain`: endpoints in order; the first `found` wins, else a
/// `not_found`, else the last other result.
async fn fetch_rdap_for_domain(registrable_domain: &str) -> ParsedRdap {
	let bootstrap = load_iana_rdap_bootstrap().await;
	let endpoints = rdap_endpoints_for_domain(registrable_domain, Some(&bootstrap));
	let mut not_found: Option<ParsedRdap> = None;
	let mut fallback = empty_rdap(LookupStatus::Error, None);
	for url in endpoints {
		let result = fetch_rdap_url(&url).await;
		match result.lookup_status {
			LookupStatus::Found => return result,
			LookupStatus::NotFound => not_found = Some(result),
			_ => fallback = result,
		}
	}
	not_found.unwrap_or(fallback)
}

struct RegistrarCacheEntry {
	created_at: Option<String>,
	fetched_at: Instant,
}

static REGISTRAR_CREATION_CACHE: LazyLock<Mutex<HashMap<String, RegistrarCacheEntry>>> =
	LazyLock::new(|| Mutex::new(HashMap::new()));
const REGISTRAR_CACHE_TTL: Duration = Duration::from_secs(12 * 60 * 60);

fn remember_registrar_date(key: String, created_at: Option<String>) {
	if let Ok(mut cache) = REGISTRAR_CREATION_CACHE.lock() {
		cache.insert(
			key,
			RegistrarCacheEntry {
				created_at,
				fetched_at: Instant::now(),
			},
		);
	}
}

/// Pre-fills the registrar date cache for `domain_name`, so a service's
/// tests can answer [`get_registrar_creation_date`] without RDAP traffic.
#[doc(hidden)]
pub fn seed_registrar_creation_date(domain_name: &str, created_at: Option<&str>) {
	remember_registrar_date(domain_name.to_lowercase(), created_at.map(str::to_string));
}

/// `getRegistrarCreationDate`: the registrar's registration date (ISO), or
/// `None` when RDAP has none. Cached per name for 12 h.
pub async fn get_registrar_creation_date(domain_name: &str) -> Option<String> {
	let key = domain_name.to_lowercase();
	if let Ok(cache) = REGISTRAR_CREATION_CACHE.lock()
		&& let Some(cached) = cache.get(&key)
		&& cached.fetched_at.elapsed() < REGISTRAR_CACHE_TTL
	{
		return cached.created_at.clone();
	}
	let cleaned = clean_domain_input(domain_name);
	let registrable_domain = if cleaned.is_empty() || is_ip(&cleaned) {
		cleaned
	} else {
		psl::registrable_domain(&cleaned).unwrap_or(cleaned)
	};
	let rdap = fetch_rdap_for_domain(&registrable_domain).await;
	let created_at = rdap.created_at;
	remember_registrar_date(key, created_at.clone());
	created_at
}

/// `getRegistrarAgeDays`.
pub async fn get_registrar_age_days(domain_name: &str, now: NaiveDateTime) -> Option<i64> {
	let created_at = get_registrar_creation_date(domain_name).await?;
	let created = parse_js_date(&created_at)?;
	Some(get_domain_age_days(created.naive_utc(), now))
}

/// Where [`check_domain_age_daily_cap`] got the age from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeSource {
	Stored,
	Rdap,
	Reloop,
	Override,
}

impl AgeSource {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Stored => "stored",
			Self::Rdap => "rdap",
			Self::Reloop => "reloop",
			Self::Override => "override",
		}
	}
}

/// `checkDomainAgeDailyCap`'s `domain` argument.
#[derive(Debug, Clone)]
pub struct DomainAgeInput<'a> {
	pub id: &'a str,
	pub domain: &'a str,
	pub created_at: NaiveDateTime,
	/// Stored registrar date (captured at domain creation). Skips live RDAP.
	pub registered_at: Option<NaiveDateTime>,
	/// Admin override: when set, wins over the age band.
	pub daily_cap_override: Option<i64>,
}

/// `checkDomainAgeDailyCap`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainAgeCapResult {
	pub allowed: bool,
	pub cap: DomainAgeCap,
	pub age_days: i64,
	pub sent_today: i64,
	pub registrar_creation_date: Option<String>,
	pub source: AgeSource,
}

/// `checkDomainAgeDailyCap`: stored registrar date, else live RDAP (written
/// back to the domain, fire-and-forget), else the Reloop creation date; the
/// admin override can only raise the cap.
pub async fn check_domain_age_daily_cap(
	db: &PgPool,
	domain: &DomainAgeInput<'_>,
	recipient_count: i64,
	now: NaiveDateTime,
) -> anyhow::Result<DomainAgeCapResult> {
	let age_days;
	let mut source;
	let registrar_creation_date;
	if let Some(stored) = domain.registered_at {
		// Preferred: captured once via RDAP at domain creation.
		registrar_creation_date = Some(iso(Utc.from_utc_datetime(&stored)));
		age_days = get_domain_age_days(stored, now);
		source = AgeSource::Stored;
	} else {
		let registrar_created_at = get_registrar_creation_date(domain.domain).await;
		match registrar_created_at
			.as_deref()
			.and_then(|created| parse_js_date(created).map(|d| (created, d)))
		{
			Some((created_iso, created)) => {
				let created = created.naive_utc();
				age_days = get_domain_age_days(created, now);
				source = AgeSource::Rdap;
				registrar_creation_date = Some(created_iso.to_string());
				// Write-back: persist the live lookup so the next send reads the
				// stored value. Fire-and-forget: a lost write just retries on
				// the next send; the send itself never fails because of this.
				let db = db.clone();
				let domain_id = domain.id.to_string();
				tokio::spawn(async move {
					let _ = sqlx::query(
						"UPDATE domain SET registered_at = $2, registration_age_checked_at = $3, \
						 updated_at = $4 WHERE id = $1",
					)
					.bind(&domain_id)
					.bind(created)
					.bind(now)
					.bind(reloop_service::billing::now_millis())
					.execute(&db)
					.await;
				});
			}
			None => {
				age_days = get_domain_age_days(domain.created_at, now);
				source = AgeSource::Reloop;
				registrar_creation_date = None;
			}
		}
	}
	let cap = resolve_effective_daily_cap(
		get_domain_initial_daily_cap(age_days),
		domain.daily_cap_override,
	);
	if domain.daily_cap_override.is_some() {
		source = AgeSource::Override;
	}
	let Some(cap_value) = cap else {
		return Ok(DomainAgeCapResult {
			allowed: true,
			cap,
			age_days,
			sent_today: 0,
			registrar_creation_date,
			source,
		});
	};
	let sent_today = get_domain_daily_sent_count(db, domain.id, now).await?;
	let allowed = sent_today + recipient_count <= cap_value;
	Ok(DomainAgeCapResult {
		allowed,
		cap,
		age_days,
		sent_today,
		registrar_creation_date,
		source,
	})
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn at(s: &str) -> NaiveDateTime {
		DateTime::parse_from_rfc3339(s).unwrap().naive_utc()
	}

	#[test]
	fn age_bands() {
		assert_eq!(get_domain_initial_daily_cap(0), Some(20));
		assert_eq!(get_domain_initial_daily_cap(1), Some(20));
		assert_eq!(get_domain_initial_daily_cap(2), Some(50));
		assert_eq!(get_domain_initial_daily_cap(3), Some(50));
		assert_eq!(get_domain_initial_daily_cap(4), Some(100));
		assert_eq!(get_domain_initial_daily_cap(7), Some(100));
		assert_eq!(get_domain_initial_daily_cap(8), Some(250));
		assert_eq!(get_domain_initial_daily_cap(14), Some(250));
		assert_eq!(get_domain_initial_daily_cap(15), Some(500));
		assert_eq!(get_domain_initial_daily_cap(30), Some(500));
		assert_eq!(get_domain_initial_daily_cap(31), None);
	}

	#[test]
	fn age_days_floor_and_clamp() {
		let now = at("2026-09-16T10:00:00.000Z");
		assert_eq!(get_domain_age_days(at("2026-09-16T11:00:00.000Z"), now), 0);
		assert_eq!(get_domain_age_days(now, now), 0);
		assert_eq!(get_domain_age_days(at("2026-09-15T10:00:00.001Z"), now), 0);
		assert_eq!(get_domain_age_days(at("2026-09-15T10:00:00.000Z"), now), 1);
		assert_eq!(get_domain_age_days(at("2026-08-01T00:00:00.000Z"), now), 46);
		assert_eq!(
			get_domain_age_cap_for_domain(at("2026-09-12T10:00:00.000Z"), now),
			Some(100)
		);
	}

	#[test]
	fn override_only_raises_the_cap() {
		assert_eq!(resolve_effective_daily_cap(Some(20), None), Some(20));
		assert_eq!(
			resolve_effective_daily_cap(Some(20), Some(1000)),
			Some(1000)
		);
		assert_eq!(resolve_effective_daily_cap(Some(500), Some(100)), Some(500));
		assert_eq!(resolve_effective_daily_cap(None, Some(100)), None);
	}

	#[test]
	fn cleans_domain_input() {
		assert_eq!(
			clean_domain_input("  HTTPS://Shop.Example.co.uk/path?q#x "),
			"shop.example.co.uk"
		);
		assert_eq!(clean_domain_input("example.com#a"), "example.com");
		assert_eq!(
			to_registrable_domain("https://mail.example.co.uk/"),
			Some("example.co.uk".into())
		);
		assert_eq!(to_registrable_domain("192.0.2.1"), None);
		assert_eq!(to_registrable_domain("  "), None);
	}

	#[test]
	fn parses_rdap_events() {
		let parsed = parse_rdap_response(&json!({
			"events": [
				{ "eventAction": "registration", "eventDate": "2001-02-03T04:05:06Z" },
				{ "eventAction": "expiration", "eventDate": "2030-02-03T04:05:06Z" },
				{ "eventAction": "last changed", "eventDate": "2020-01-01T00:00:00Z" },
			]
		}))
		.unwrap();
		assert_eq!(parsed.lookup_status, LookupStatus::Found);
		assert_eq!(
			parsed.created_at.as_deref(),
			Some("2001-02-03T04:05:06.000Z")
		);
		assert_eq!(
			parsed.expires_at.as_deref(),
			Some("2030-02-03T04:05:06.000Z")
		);

		let none = parse_rdap_response(&json!({ "events": "x" })).unwrap();
		assert_eq!(none.lookup_status, LookupStatus::Found);
		assert_eq!(none.created_at, None);

		assert_eq!(
			parse_rdap_response(&Value::Null).unwrap().lookup_status,
			LookupStatus::NotFound
		);
		// A null event or an invalid date throws in JS.
		assert!(parse_rdap_response(&json!({ "events": [null] })).is_err());
		assert!(
			parse_rdap_response(&json!({
				"events": [{ "eventAction": "registration", "eventDate": "nope" }]
			}))
			.is_err()
		);
	}

	#[test]
	fn classifies_rdap_http_status() {
		assert_eq!(
			classify_rdap_http(
				404,
				&json!({ "title": "No RDAP service is available for x" })
			)
			.unwrap()
			.lookup_status,
			LookupStatus::NoRdapService
		);
		assert_eq!(
			classify_rdap_http(404, &Value::Null).unwrap().lookup_status,
			LookupStatus::NotFound
		);
		let error = classify_rdap_http(503, &Value::Null).unwrap();
		assert_eq!(error.lookup_status, LookupStatus::Error);
		assert_eq!(error.raw_status, Some(503));
	}

	#[test]
	fn parses_the_iana_bootstrap() {
		let map = parse_iana_rdap_bootstrap(&json!({
			"services": [
				[["COM", "net"], ["https://rdap.verisign.com/com/v1/"]],
				[["empty"], []],
			]
		}));
		assert_eq!(
			map.get("com").map(String::as_str),
			Some("https://rdap.verisign.com/com/v1/")
		);
		assert_eq!(
			map.get("net").map(String::as_str),
			Some("https://rdap.verisign.com/com/v1/")
		);
		assert!(!map.contains_key("empty"));
	}
}
