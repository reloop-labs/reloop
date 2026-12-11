//! Small JavaScript-compatible helpers, so the ported tools produce the same
//! strings and numbers the TS service did (`String#trim`, `/\s+/`,
//! `parseInt`, `net.isIP`, `url.domainToASCII`, `Buffer.from(_, "base64")`).
//! Shared by the auth-checker, spoof-checker, who-sends and dns-lookup ports.

use std::{
	future::{Future, poll_fn},
	net::IpAddr,
	pin::Pin,
	task::Poll,
};

use chrono::{SecondsFormat, Utc};

/// JS `\s`: WhiteSpace and LineTerminator code points.
pub fn is_js_whitespace(c: char) -> bool {
	matches!(
		c,
		'\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
			..='\u{200A}'
				| '\u{2028}'
				| '\u{2029}'
				| '\u{202F}'
				| '\u{205F}'
				| '\u{3000}'
				| '\u{FEFF}'
	)
}

/// `String#trim`.
pub fn trim(s: &str) -> &str {
	s.trim_matches(is_js_whitespace)
}

/// `s.split(/\s+/).filter(Boolean)`.
pub fn split_whitespace(s: &str) -> impl Iterator<Item = &str> {
	s.split(is_js_whitespace).filter(|part| !part.is_empty())
}

/// `String#length` (UTF-16 code units), what TypeBox's `maxLength` counts.
pub fn utf16_len(s: &str) -> usize {
	s.chars().map(char::len_utf16).sum()
}

/// `Number.parseInt(s, 10)`: leading whitespace, an optional sign, then
/// decimal digits up to the first non-digit. `None` is `NaN`. Saturates far
/// beyond any value a DNS tag can sensibly carry.
pub fn parse_int(s: &str) -> Option<i64> {
	let s = s.trim_start_matches(is_js_whitespace);
	let (negative, digits) = match s.as_bytes().first() {
		Some(b'-') => (true, &s[1..]),
		Some(b'+') => (false, &s[1..]),
		_ => (false, s),
	};
	let digits: &str = &digits[..digits
		.bytes()
		.position(|b| !b.is_ascii_digit())
		.unwrap_or(digits.len())];
	if digits.is_empty() {
		return None;
	}
	let value = digits.bytes().fold(0i64, |acc, b| {
		acc.saturating_mul(10).saturating_add(i64::from(b - b'0'))
	});
	Some(if negative { -value } else { value })
}

/// `net.isIP(s) !== 0`: canonical dotted-quad IPv4 (no leading zeros) or
/// IPv6, optionally with a `%zone`.
pub fn is_ip(s: &str) -> bool {
	if s.parse::<IpAddr>().is_ok() {
		return true;
	}
	match s.split_once('%') {
		Some((addr, zone)) => {
			!zone.is_empty()
				&& addr.contains(':')
				&& addr.parse::<std::net::Ipv6Addr>().is_ok()
				&& zone
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':' | b'_'))
		}
		None => false,
	}
}

/// `new Date().toISOString()`.
pub fn iso_now() -> String {
	Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Forbidden domain code points (WHATWG URL): a host containing one makes
/// `url.domainToASCII` return `""`.
fn is_forbidden_domain_char(c: char) -> bool {
	c <= '\u{1F}'
		|| c == '\u{7F}'
		|| matches!(
			c,
			' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|'
		)
}

/// `url.domainToASCII(input) || input` as Bun runs it, for an already
/// lowercased host: UTS 46 to ASCII (punycode) and the forbidden host code
/// point check. Bun neither parses IPv4 number forms (`0x7f.1` stays) nor
/// percent-decodes. On failure the input comes back unchanged, as the TS
/// fallback did.
pub fn domain_to_ascii_or_input(input: &str) -> String {
	if input.is_empty() || input.chars().any(is_forbidden_domain_char) {
		return input.to_string();
	}
	// `normalize_domain` strips a trailing dot; UTS 46 keeps empty labels.
	let body = input.trim_end_matches('.');
	let dots = &input[body.len()..];
	let ascii = if body.is_ascii() {
		// ASCII maps to its lowercase form (the input is lowercased already);
		// an invalid `xn--` label fails, and the fallback is the input too.
		body.to_ascii_lowercase()
	} else {
		let converted = reloop_dns::name::normalize_domain(body);
		if converted == body
			|| !converted.is_ascii()
			|| converted.chars().any(is_forbidden_domain_char)
		{
			// The conversion failed: TS fell back to the input.
			return input.to_string();
		}
		converted
	};
	format!("{ascii}{dots}")
}

/// Length of `Buffer.from(s, "base64")`: characters outside the base64 (and
/// base64url) alphabet are skipped, decoding stops at the first `=`, and a
/// trailing group of n characters yields `n * 3 / 4` bytes.
pub fn base64_decoded_len(s: &str) -> usize {
	let mut count = 0usize;
	for b in s.bytes() {
		match b {
			b'=' => break,
			b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' | b'-' | b'_' => count += 1,
			_ => {}
		}
	}
	count / 4 * 3 + (count % 4) * 3 / 4
}

/// The first match of `/<tag>([^<stop>]+)/i`: the run after the first
/// case-insensitive occurrence of `tag` that is followed by at least one
/// character not in `stop`.
pub fn match_after<'a>(s: &'a str, tag: &str, stop: impl Fn(char) -> bool) -> Option<&'a str> {
	let bytes = s.as_bytes();
	let tag = tag.as_bytes();
	let mut i = 0;
	while i + tag.len() <= bytes.len() {
		if bytes[i..i + tag.len()].eq_ignore_ascii_case(tag) {
			let rest = &s[i + tag.len()..];
			let end = rest.find(&stop).unwrap_or(rest.len());
			if end > 0 {
				return Some(&rest[..end]);
			}
		}
		i += 1;
		while i < bytes.len() && !s.is_char_boundary(i) {
			i += 1;
		}
	}
	None
}

/// Runs `futures` concurrently and returns every output, in order.
pub async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
	let mut pending: Vec<Option<Pin<Box<F>>>> =
		futures.into_iter().map(|f| Some(Box::pin(f))).collect();
	let mut outputs: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
	poll_fn(|cx| {
		let mut all_done = true;
		for (slot, output) in pending.iter_mut().zip(outputs.iter_mut()) {
			if let Some(future) = slot {
				match future.as_mut().poll(cx) {
					Poll::Ready(value) => {
						*output = Some(value);
						*slot = None;
					}
					Poll::Pending => all_done = false,
				}
			}
		}
		if all_done {
			Poll::Ready(())
		} else {
			Poll::Pending
		}
	})
	.await;
	outputs.into_iter().flatten().collect()
}

/// Runs `futures` concurrently and returns the first `Some` **in list order**
/// (with its index) as soon as every earlier future has finished with
/// `None`. The rest are dropped (cancelled). Same answer as trying them one
/// after another, without the sequential latency.
pub async fn first_in_order<F, T>(futures: Vec<F>) -> Option<(usize, T)>
where
	F: Future<Output = Option<T>>,
{
	let mut pending: Vec<Option<Pin<Box<F>>>> =
		futures.into_iter().map(|f| Some(Box::pin(f))).collect();
	let mut outputs: Vec<Option<Option<T>>> = pending.iter().map(|_| None).collect();
	poll_fn(|cx| {
		for (slot, output) in pending.iter_mut().zip(outputs.iter_mut()) {
			if let Some(future) = slot
				&& let Poll::Ready(value) = future.as_mut().poll(cx)
			{
				*output = Some(value);
				*slot = None;
			}
		}
		for (index, output) in outputs.iter_mut().enumerate() {
			match output {
				None => return Poll::Pending,
				Some(None) => {}
				Some(found) => return Poll::Ready(found.take().map(|value| (index, value))),
			}
		}
		Poll::Ready(None)
	})
	.await
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn trims_and_splits_like_js() {
		assert_eq!(trim("\u{FEFF} a b\u{A0}\n"), "a b");
		assert_eq!(
			split_whitespace(" v=spf1\u{3000}a  -all ").collect::<Vec<_>>(),
			["v=spf1", "a", "-all"]
		);
		assert_eq!(utf16_len("a😀"), 3);
	}

	#[test]
	fn parse_int_matches_js() {
		assert_eq!(parse_int("50"), Some(50));
		assert_eq!(parse_int(" 25abc"), Some(25));
		assert_eq!(parse_int("-5"), Some(-5));
		assert_eq!(parse_int("abc"), None);
		assert_eq!(parse_int(""), None);
		assert_eq!(parse_int("0"), Some(0));
		assert_eq!(parse_int("+"), None);
	}

	#[test]
	fn is_ip_matches_node() {
		assert!(is_ip("1.2.3.4"));
		assert!(is_ip("::1"));
		assert!(is_ip("fe80::1%eth0"));
		assert!(!is_ip("01.2.3.4"));
		assert!(!is_ip("example.com"));
		assert!(!is_ip("1.2.3"));
	}

	#[test]
	fn domain_to_ascii_matches_whatwg() {
		assert_eq!(domain_to_ascii_or_input("example.com"), "example.com");
		assert_eq!(domain_to_ascii_or_input("münchen.de"), "xn--mnchen-3ya.de");
		assert_eq!(domain_to_ascii_or_input("a.com."), "a.com.");
		assert_eq!(domain_to_ascii_or_input("user@x.com"), "user@x.com");
		assert_eq!(domain_to_ascii_or_input("x.com:443"), "x.com:443");
		assert_eq!(domain_to_ascii_or_input("0x7f.1"), "0x7f.1");
		assert_eq!(domain_to_ascii_or_input("exa%6dple.com"), "exa%6dple.com");
		assert_eq!(domain_to_ascii_or_input("ｆｏｏ.com"), "foo.com");
		assert_eq!(domain_to_ascii_or_input("1.2.3.999"), "1.2.3.999");
		assert_eq!(domain_to_ascii_or_input("a_b.com"), "a_b.com");
		assert_eq!(domain_to_ascii_or_input(""), "");
	}

	#[test]
	fn base64_length_matches_buffer() {
		assert_eq!(base64_decoded_len("AAAA"), 3);
		assert_eq!(base64_decoded_len("AAAAAA=="), 4);
		assert_eq!(base64_decoded_len("AAAAA"), 3);
		assert_eq!(base64_decoded_len("AA!!AA"), 3);
		assert_eq!(base64_decoded_len(&"A".repeat(392)), 294);
		assert_eq!(base64_decoded_len(""), 0);
	}

	#[test]
	fn match_after_mirrors_the_regexes() {
		let ws = is_js_whitespace;
		assert_eq!(
			match_after("v=BIMI1; l=https://x/l.svg; a=", "l=", |c| c == ';'),
			Some("https://x/l.svg")
		);
		assert_eq!(match_after("v=BIMI1; a=;", "a=", |c| c == ';'), None);
		assert_eq!(
			match_after("v=spf1 REDIRECT= redirect=_spf.x.com", "redirect=", ws),
			Some("_spf.x.com")
		);
		assert_eq!(match_after("ü l=é", "l=", |c| c == ';'), Some("é"));
	}

	#[tokio::test]
	async fn first_in_order_prefers_earlier_hits() {
		use std::time::Duration;
		let delays = [30u64, 5, 1];
		let hits = [false, true, true];
		let futures = delays
			.iter()
			.zip(hits)
			.map(|(ms, hit)| async move {
				tokio::time::sleep(Duration::from_millis(*ms)).await;
				hit.then_some(*ms)
			})
			.collect();
		assert_eq!(first_in_order(futures).await, Some((1, 5)));
		let none: Vec<std::future::Ready<Option<u8>>> = vec![std::future::ready(None)];
		assert_eq!(first_in_order(none).await, None);
		let joined = join_all(vec![std::future::ready(1), std::future::ready(2)]).await;
		assert_eq!(joined, [1, 2]);
	}
}
