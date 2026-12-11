//! Formatting that must match what the react-email templates computed in
//! JavaScript, byte for byte (the golden tests compare the HTML).

/// `DEFAULT_APP_NAME` in `@reloop/brand`.
pub const DEFAULT_APP_NAME: &str = "Reloop";

/// Hidden preview length and filler, as in react-email's `<Preview>`.
const PREVIEW_MAX_LENGTH: usize = 200;
const PREVIEW_FILLER: &str = "\u{a0}\u{200c}\u{200b}\u{200d}\u{200e}\u{200f}\u{feff}";

/// `resolveAppName` from `@reloop/brand`: unset or "Reloop" is the default
/// name, anything else is shown as `Self-hosted Reloop × <name>`.
pub fn resolve_app_name(raw: Option<&str>) -> String {
	let name = raw.unwrap_or("").trim();
	let name = strip_self_hosted_prefix(name).trim();
	if name.is_empty() || name.eq_ignore_ascii_case(DEFAULT_APP_NAME) {
		return DEFAULT_APP_NAME.to_string();
	}
	format!("Self-hosted {DEFAULT_APP_NAME} × {name}")
}

/// `/^self-hosted\s+reloop\s*×\s*/i`
fn strip_self_hosted_prefix(name: &str) -> &str {
	let Some(rest) = strip_prefix_ignore_ascii_case(name, "self-hosted") else {
		return name;
	};
	let after_ws = rest.trim_start();
	if after_ws.len() == rest.len() {
		return name;
	}
	let Some(rest) = strip_prefix_ignore_ascii_case(after_ws, "reloop") else {
		return name;
	};
	let Some(rest) = rest.trim_start().strip_prefix('×') else {
		return name;
	};
	rest.trim_start()
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
	let head = s.get(..prefix.len())?;
	head.eq_ignore_ascii_case(prefix)
		.then(|| &s[prefix.len()..])
}

/// `fullName ? fullName.split(" ").at(0) : fallback`
pub fn first_name(full_name: Option<&str>, fallback: &str) -> String {
	match full_name {
		Some(name) if !name.is_empty() => name.split(' ').next().unwrap_or_default().to_string(),
		_ => fallback.to_string(),
	}
}

/// JavaScript `Number.prototype.toFixed`: rounds the exact binary value half
/// up (Rust's `{:.N}` rounds ties to even, e.g. `0.125` → `0.12`, JS `0.13`).
pub fn to_fixed(x: f64, digits: usize) -> String {
	if !x.is_finite() || x.abs() >= 1e21 {
		return js_number(x);
	}
	let negative = x < 0.0;
	// Every finite double has a terminating decimal expansion; 1100 places
	// is enough for all of them, so this is exact.
	let exact = format!("{:.1100}", x.abs());
	let (int_part, frac_part) = exact.split_once('.').unwrap_or((&exact, ""));
	let mut kept: Vec<u8> = int_part
		.bytes()
		.chain(frac_part.bytes().take(digits))
		.collect();
	if frac_part.as_bytes().get(digits).is_some_and(|d| *d >= b'5') {
		let mut i = kept.len();
		loop {
			if i == 0 {
				kept.insert(0, b'1');
				break;
			}
			i -= 1;
			if kept[i] == b'9' {
				kept[i] = b'0';
			} else {
				kept[i] += 1;
				break;
			}
		}
	}
	let split = kept.len() - digits;
	let mut out = String::with_capacity(kept.len() + 2);
	if negative {
		out.push('-');
	}
	out.push_str(std::str::from_utf8(&kept[..split]).unwrap_or("0"));
	if digits > 0 {
		out.push('.');
		out.push_str(std::str::from_utf8(&kept[split..]).unwrap_or(""));
	}
	out
}

/// `String(n)` for the numbers these templates print.
pub fn js_number(x: f64) -> String {
	if x.is_nan() {
		return "NaN".into();
	}
	if x.is_infinite() {
		return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
	}
	if x == x.trunc() && x.abs() < 1e21 {
		return format!("{x:.0}");
	}
	// Shortest round-trip digits, as JS prints them in this range.
	format!("{x}")
}

/// `formatRate` in `emails/reputation-notice.tsx`.
pub fn format_rate(rate: f64) -> String {
	format!(
		"{}%",
		to_fixed(rate * 100.0, if rate < 0.01 { 2 } else { 1 })
	)
}

/// `n.toLocaleString("en-US")` for integers.
pub fn group_thousands(n: i64) -> String {
	let digits = n.unsigned_abs().to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
	if n < 0 {
		out.push('-');
	}
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i).is_multiple_of(3) {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// JavaScript `encodeURIComponent` (UTF-8, everything but `A-Za-z0-9-_.!~*'()`).
pub fn encode_uri_component(s: &str) -> String {
	let mut out = String::with_capacity(s.len());
	for b in s.bytes() {
		if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
			out.push(b as char);
		} else {
			out.push_str(&format!("%{b:02X}"));
		}
	}
	out
}

/// What react-email's `<Preview>` shows: the text cut to 200 UTF-16 units.
pub fn preview_text(text: &str) -> String {
	let units: Vec<u16> = text.encode_utf16().collect();
	if units.len() <= PREVIEW_MAX_LENGTH {
		return text.to_string();
	}
	String::from_utf16_lossy(&units[..PREVIEW_MAX_LENGTH])
}

/// The filler react-email appends to a preview shorter than 200 UTF-16 units,
/// as HTML. Pass the output of [`preview_text`].
pub fn preview_padding(preview: &str) -> String {
	let len = preview.encode_utf16().count();
	if len >= PREVIEW_MAX_LENGTH {
		return String::new();
	}
	format!(
		"<div>{}</div>",
		PREVIEW_FILLER.repeat(PREVIEW_MAX_LENGTH - len)
	)
}

/// `String(n).padStart(2, "0")`
pub fn pad2(n: i64) -> String {
	format!("{n:02}")
}

/// React's `escapeTextForBrowser`: `&`, `<`, `>`, `"` and `'` (not `/`, which
/// MiniJinja's HTML escaping would also encode).
pub fn escape_html(s: &str, out: &mut String) {
	let mut last = 0;
	for (i, b) in s.bytes().enumerate() {
		let rep = match b {
			b'&' => "&amp;",
			b'<' => "&lt;",
			b'>' => "&gt;",
			b'"' => "&quot;",
			b'\'' => "&#x27;",
			_ => continue,
		};
		out.push_str(&s[last..i]);
		out.push_str(rep);
		last = i + 1;
	}
	out.push_str(&s[last..]);
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn to_fixed_matches_javascript() {
		assert_eq!(to_fixed(0.125, 2), "0.13");
		assert_eq!(to_fixed(2.5, 0), "3");
		assert_eq!(to_fixed(1.005, 2), "1.00"); // 1.00499999999999989...
		assert_eq!(to_fixed(3.87, 1), "3.9");
		assert_eq!(to_fixed(9.99, 1), "10.0");
		assert_eq!(to_fixed(0.0, 2), "0.00");
		assert_eq!(to_fixed(-0.125, 2), "-0.13");
		assert_eq!(to_fixed(99.95, 1), "100.0"); // 99.9500000000000028...
	}

	#[test]
	fn format_rate_matches_template() {
		assert_eq!(format_rate(0.0387), "3.9%");
		assert_eq!(format_rate(0.05), "5.0%");
		assert_eq!(format_rate(0.003), "0.30%");
		assert_eq!(format_rate(0.00125), "0.13%");
		assert_eq!(format_rate(0.0), "0.00%");
	}

	#[test]
	fn thousands() {
		assert_eq!(group_thousands(0), "0");
		assert_eq!(group_thousands(999), "999");
		assert_eq!(group_thousands(1000), "1,000");
		assert_eq!(group_thousands(1_234_567), "1,234,567");
		assert_eq!(group_thousands(-1234), "-1,234");
	}

	#[test]
	fn encode_uri_component_matches_javascript() {
		assert_eq!(
			encode_uri_component("o'brien+test/é&\"<x>\"@exämple.com"),
			"o'brien%2Btest%2F%C3%A9%26%22%3Cx%3E%22%40ex%C3%A4mple.com"
		);
		assert_eq!(encode_uri_component("a-b_c.d!e~f*g(h)"), "a-b_c.d!e~f*g(h)");
		assert_eq!(encode_uri_component("a b?c=d#e"), "a%20b%3Fc%3Dd%23e");
	}

	#[test]
	fn app_name() {
		assert_eq!(resolve_app_name(None), "Reloop");
		assert_eq!(resolve_app_name(Some("  reloop ")), "Reloop");
		assert_eq!(resolve_app_name(Some("Acme")), "Self-hosted Reloop × Acme");
		assert_eq!(
			resolve_app_name(Some("Self-hosted Reloop × Acme")),
			"Self-hosted Reloop × Acme"
		);
		assert_eq!(
			resolve_app_name(Some("self-hosted  RELOOP×Acme")),
			"Self-hosted Reloop × Acme"
		);
		assert_eq!(
			resolve_app_name(Some("Self-hostedReloop × Acme")),
			"Self-hosted Reloop × Self-hostedReloop × Acme"
		);
	}

	#[test]
	fn first_names() {
		assert_eq!(first_name(Some("Dana Scully"), "there"), "Dana");
		assert_eq!(first_name(Some(""), "there"), "there");
		assert_eq!(first_name(None, "User"), "User");
		assert_eq!(first_name(Some(" Dana"), "there"), "");
	}

	#[test]
	fn preview_is_cut_and_padded_in_utf16_units() {
		assert_eq!(preview_padding("abc").matches('\u{feff}').count(), 197);
		let long = "😀".repeat(150); // 300 UTF-16 units
		let cut = preview_text(&long);
		assert_eq!(cut.encode_utf16().count(), 200);
		assert_eq!(preview_padding(&cut), "");
	}

	#[test]
	fn escapes_like_react() {
		let mut out = String::new();
		escape_html(r#"<a href="x">'&'/</a>"#, &mut out);
		assert_eq!(
			out,
			"&lt;a href=&quot;x&quot;&gt;&#x27;&amp;&#x27;/&lt;/a&gt;"
		);
	}
}
