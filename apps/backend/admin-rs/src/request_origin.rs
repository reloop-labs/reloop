//! Origin checks for the admin service (`lib/request-origin.ts`).
//!
//! Admin and support routes authenticate with the better-auth session cookie,
//! which is `SameSite=Lax`. Lax still sends the cookie on requests from any
//! *same-site* origin (every `*.reloop.sh` subdomain), and a body-less POST is
//! a "simple" request that skips CORS preflight. So the cookie alone does not
//! prove the request came from our console or dashboard: these helpers do.
//!
//! Used by `origin_guard.rs` (CSRF), `cors.rs` (credentialed CORS) and the
//! support WebSocket upgrade ([`check_websocket_origin`]).

use std::collections::BTreeSet;

use axum::http::{HeaderMap, Method};
use reqwest::Url;

/// The browser origins allowed to call the admin API with credentials.
pub type AllowedOrigins = BTreeSet<String>;

/// `new URL(value).origin` for an http(s) URL, else `None` (including the
/// literal `null` origin). Lowercase, default port dropped.
pub fn origin_of(value: &str) -> Option<String> {
	let value = value.trim();
	if value.is_empty() {
		return None;
	}
	let url = Url::parse(value).ok()?;
	if !matches!(url.scheme(), "http" | "https") {
		return None;
	}
	url.host_str()?;
	Some(url.origin().ascii_serialization())
}

/// `host[:port]` of an origin, as `URL.host` reports it.
fn host_of(origin: &str) -> Option<String> {
	let url = Url::parse(origin).ok()?;
	let host = url.host_str()?;
	Some(match url.port() {
		Some(port) => format!("{host}:{port}"),
		None => host.to_string(),
	})
}

/// The app's own origin (dashboard), the console's, and any extra origins
/// in `ADMIN_ALLOWED_ORIGINS` (comma-separated, full origins).
pub fn build_allowed_origins(
	base_url: &str,
	console_base_url: &str,
	admin_allowed_origins: &str,
) -> AllowedOrigins {
	[base_url, console_base_url]
		.into_iter()
		.chain(admin_allowed_origins.split(','))
		.filter_map(origin_of)
		.collect()
}

/// True when `origin` is allow-listed, or is the very host the request was
/// sent to (same-origin; a browser always sets Host to the target, so a
/// cross-site page cannot fake this match).
pub fn is_trusted_origin(
	origin: Option<&str>,
	host: Option<&str>,
	allowed: &AllowedOrigins,
) -> bool {
	let Some(normalized) = origin.and_then(origin_of) else {
		return false;
	};
	if allowed.contains(&normalized) {
		return true;
	}
	match (host, host_of(&normalized)) {
		(Some(host), Some(origin_host)) if !host.is_empty() => {
			origin_host == host.to_ascii_lowercase()
		}
		_ => false,
	}
}

/// `Err(why)` when a request must be refused.
pub type OriginVerdict = Result<(), String>;

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
	headers.get(name).and_then(|value| value.to_str().ok())
}

/// CSRF check for a request.
///
/// - Safe methods (`GET`, `HEAD`, `OPTIONS`) pass.
/// - `Sec-Fetch-Site: same-origin` (or `none`, a user-typed navigation) is
///   trusted outright; browsers set it and pages cannot override it.
/// - Otherwise a present `Origin` must be trusted (see [`is_trusted_origin`]).
///   `same-site` is NOT enough: that is exactly the sibling-subdomain case.
/// - A request with neither header is not from a modern browser, so there is
///   no ambient cookie to abuse; it is let through to normal auth.
pub fn check_request_origin(
	method: &Method,
	headers: &HeaderMap,
	allowed: &AllowedOrigins,
) -> OriginVerdict {
	if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
		return Ok(());
	}
	let fetch_site = header(headers, "sec-fetch-site").map(str::to_ascii_lowercase);
	if matches!(fetch_site.as_deref(), Some("same-origin" | "none")) {
		return Ok(());
	}
	let Some(origin) = header(headers, "origin") else {
		return match fetch_site {
			None => Ok(()),
			Some(site) => Err(format!("A {site} request arrived without an Origin header")),
		};
	};
	if is_trusted_origin(Some(origin), header(headers, "host"), allowed) {
		return Ok(());
	}
	Err(format!("Origin {origin} is not allowed to call this API"))
}

/// Origin check for the support WebSocket upgrade. Browsers always send
/// Origin on a WebSocket handshake and never apply CORS to it, so a missing
/// or foreign Origin is refused (cross-site WebSocket hijacking).
pub fn check_websocket_origin(headers: &HeaderMap, allowed: &AllowedOrigins) -> OriginVerdict {
	let Some(origin) = header(headers, "origin").filter(|o| !o.is_empty()) else {
		return Err("The WebSocket handshake had no Origin header".into());
	};
	if is_trusted_origin(Some(origin), header(headers, "host"), allowed) {
		return Ok(());
	}
	Err(format!("Origin {origin} may not open the support socket"))
}

#[cfg(test)]
pub(crate) mod tests {
	use axum::http::HeaderValue;

	use super::*;

	pub(crate) fn allowed() -> AllowedOrigins {
		build_allowed_origins(
			"https://reloop.sh",
			"https://console.reloop.sh/",
			" https://admin.example.com , not a url,javascript:alert(1)",
		)
	}

	pub(crate) fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
		let mut headers = HeaderMap::new();
		headers.insert("host", HeaderValue::from_static("reloop.sh"));
		for (name, value) in pairs {
			headers.insert(*name, HeaderValue::from_str(value).unwrap());
		}
		headers
	}

	#[test]
	fn keeps_only_well_formed_http_origins() {
		assert_eq!(
			allowed().into_iter().collect::<Vec<_>>(),
			[
				"https://admin.example.com",
				"https://console.reloop.sh",
				"https://reloop.sh"
			]
		);
		assert_eq!(
			origin_of("HTTPS://Reloop.SH:443/x?y").as_deref(),
			Some("https://reloop.sh")
		);
		assert_eq!(
			origin_of("http://localhost:8024").as_deref(),
			Some("http://localhost:8024")
		);
		assert_eq!(origin_of("null"), None);
	}

	#[test]
	fn allows_safe_methods_from_anywhere() {
		let h = headers(&[("origin", "https://evil.example")]);
		assert!(check_request_origin(&Method::GET, &h, &allowed()).is_ok());
		assert!(check_request_origin(&Method::OPTIONS, &h, &allowed()).is_ok());
	}

	#[test]
	fn allows_same_origin_and_console() {
		let h = headers(&[
			("sec-fetch-site", "same-origin"),
			("origin", "https://reloop.sh"),
		]);
		assert!(check_request_origin(&Method::POST, &h, &allowed()).is_ok());
		let h = headers(&[
			("sec-fetch-site", "same-site"),
			("origin", "https://console.reloop.sh"),
		]);
		assert!(check_request_origin(&Method::PATCH, &h, &allowed()).is_ok());
	}

	#[test]
	fn blocks_sibling_subdomains_cross_site_and_null_origins() {
		let h = headers(&[
			("sec-fetch-site", "same-site"),
			("origin", "https://user-content.reloop.sh"),
		]);
		assert!(check_request_origin(&Method::POST, &h, &allowed()).is_err());
		let h = headers(&[("origin", "https://evil.example")]);
		assert!(check_request_origin(&Method::DELETE, &h, &allowed()).is_err());
		let h = headers(&[("origin", "null")]);
		assert!(check_request_origin(&Method::POST, &h, &allowed()).is_err());
		let h = headers(&[("sec-fetch-site", "cross-site")]);
		assert_eq!(
			check_request_origin(&Method::POST, &h, &allowed()),
			Err("A cross-site request arrived without an Origin header".into())
		);
	}

	#[test]
	fn lets_non_browser_clients_reach_auth() {
		assert!(check_request_origin(&Method::POST, &headers(&[]), &allowed()).is_ok());
	}

	#[test]
	fn treats_a_matching_host_as_same_origin() {
		assert!(is_trusted_origin(
			Some("http://localhost:8024"),
			Some("localhost:8024"),
			&allowed()
		));
		assert!(!is_trusted_origin(
			Some("https://evil.example"),
			Some("reloop.sh"),
			&allowed()
		));
		assert!(!is_trusted_origin(None, Some("reloop.sh"), &allowed()));
	}

	#[test]
	fn websocket_needs_an_allowed_origin() {
		let ok = headers(&[("origin", "https://reloop.sh")]);
		assert!(check_websocket_origin(&ok, &allowed()).is_ok());
		let evil = headers(&[("origin", "https://evil.example")]);
		assert_eq!(
			check_websocket_origin(&evil, &allowed()),
			Err("Origin https://evil.example may not open the support socket".into())
		);
		assert!(check_websocket_origin(&headers(&[]), &allowed()).is_err());
	}
}
