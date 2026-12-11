//! Golden tests: for every case in `tests/golden/<template>/`, the Rust render
//! of `<case>.json` must equal `<case>.html`, which is react-email's output for
//! the same props (written by `apps/backend/email/scripts/build-templates.ts`).

use std::path::{Path, PathBuf};

use serde_json::Value as Json;

use super::*;

fn golden_dir() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

struct Case {
	template: Template,
	name: String,
	app_name: String,
	props: Json,
	expected_html: String,
}

fn cases() -> Vec<Case> {
	let mut cases = Vec::new();
	for &template in Template::ALL {
		let dir = golden_dir().join(template.name());
		let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
			.unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
			.map(|e| e.expect("dir entry").path())
			.filter(|p| p.extension().is_some_and(|x| x == "json"))
			.collect();
		entries.sort();
		assert!(
			!entries.is_empty(),
			"no golden cases for {}",
			template.name()
		);
		for path in entries {
			let fixture: Json =
				serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture"))
					.expect("fixture json");
			cases.push(Case {
				template,
				name: path.file_stem().unwrap().to_string_lossy().into_owned(),
				app_name: resolve_app_name(fixture.get("appName").and_then(Json::as_str)),
				props: fixture["props"].clone(),
				expected_html: std::fs::read_to_string(path.with_extension("html"))
					.expect("read golden html"),
			});
		}
	}
	cases
}

/// The first differing position with some context, for a readable failure.
fn first_diff(expected: &str, actual: &str) -> String {
	let at = expected
		.bytes()
		.zip(actual.bytes())
		.position(|(a, b)| a != b)
		.unwrap_or(expected.len().min(actual.len()));
	let window = |s: &str| {
		let start = s.floor_char_boundary(at.saturating_sub(120));
		let end = s.ceil_char_boundary((at + 120).min(s.len()));
		s[start..end].to_string()
	};
	format!(
		"at byte {at} (expected {} bytes, got {}):\n  expected: …{}…\n  actual:   …{}…",
		expected.len(),
		actual.len(),
		window(expected),
		window(actual)
	)
}

#[test]
fn rust_render_matches_react_email() {
	let mut failures = Vec::new();
	let cases = cases();
	for case in &cases {
		match render_with_app_name(case.template, &case.props, &case.app_name) {
			Ok(r) if r.html == case.expected_html => {}
			Ok(r) => failures.push(format!(
				"{}/{}: {}",
				case.template.name(),
				case.name,
				first_diff(&case.expected_html, &r.html)
			)),
			Err(e) => failures.push(format!("{}/{}: {e:#}", case.template.name(), case.name)),
		}
	}
	assert!(
		failures.is_empty(),
		"{} of {} golden cases differ:\n{}",
		failures.len(),
		cases.len(),
		failures.join("\n\n")
	);
}

#[test]
fn every_template_compiles_and_has_text() {
	for case in cases() {
		let r = render_with_app_name(case.template, &case.props, &case.app_name).expect("render");
		assert!(
			!r.text.trim().is_empty(),
			"{}: empty text part",
			case.template.name()
		);
		// The hidden preview and its filler stay out of the text part.
		assert!(
			!r.text.contains('\u{feff}'),
			"{}: preview filler in text",
			case.template.name()
		);
	}
}

#[test]
fn hostile_values_are_escaped() {
	let r = render_with_app_name(
		Template::Invite,
		&serde_json::json!({
			"inviteeName": "<img src=x onerror=alert(1)>",
			"inviterName": "\"><script>alert(1)</script>",
			"inviterEmail": "a'b@example.com",
			"teamName": "{{ app_name }} {% if true %}x{% endif %}",
			"inviteUrl": "javascript:alert(1)\" onclick=\"x",
			"baseUrl": "https://reloop.sh",
		}),
		"Reloop",
	)
	.expect("render");
	assert!(!r.html.contains("<script>"));
	assert!(!r.html.contains("<img src=x"));
	assert!(!r.html.contains("\" onclick=\""));
	assert!(r.html.contains("&lt;img src=x onerror=alert(1)&gt;"));
	assert!(r.html.contains("a&#x27;b@example.com"));
	// Values are data, never template source.
	assert!(r.html.contains("{{ app_name }} {% if true %}x{% endif %}"));
}

#[test]
fn otp_url_uses_encode_uri_component() {
	let r = render(
		Template::Otp,
		&contexts::OtpContext {
			otp: "012345".into(),
			email: "a+b/c@ex.com".into(),
			base_url: "https://reloop.sh".into(),
		},
	)
	.expect("render");
	assert!(r.html.contains(
		"href=\"https://reloop.sh/dashboard/verify?otpSent=a%2Bb%2Fc%40ex.com&amp;otp=012345\""
	));
	assert!(r.html.contains(">012345</p>"));
}

#[test]
fn invalid_context_is_an_error() {
	let err = render(Template::Otp, &serde_json::json!({ "otp": "1" })).unwrap_err();
	assert!(format!("{err:#}").contains("invalid context for email template otp"));
	let mut props: Json = serde_json::from_str(include_str!(
		"../../tests/golden/reputation-notice/bounce-l1.json"
	))
	.unwrap();
	props["props"]["level"] = 5.into();
	assert!(render(Template::ReputationNotice, &props["props"]).is_err());
}

#[test]
fn custom_app_name_is_escaped_and_shown_in_footer() {
	let r = render_with_app_name(
		Template::Welcome,
		&serde_json::json!({ "fullName": "Dana", "baseUrl": "https://reloop.sh" }),
		&resolve_app_name(Some("<b>Acme</b>")),
	)
	.expect("render");
	assert!(
		r.html
			.contains("Self-hosted Reloop × &lt;b&gt;Acme&lt;/b&gt;<br/>Copyright")
	);
	assert!(!r.html.contains("<b>Acme"));
}

#[test]
fn text_part_is_readable() {
	let case = cases()
		.into_iter()
		.find(|c| c.name == "bounce-l1")
		.expect("bounce-l1 case");
	let text = render_with_app_name(case.template, &case.props, &case.app_name)
		.expect("render")
		.text;
	assert!(text.contains(
		"In the last 24 hours, 48 of the 1,240 emails Acme sent from mail.acme.com\nbounced."
	));
	assert!(text.contains("[Review Bounces][2]"));
	assert!(text.contains("[2]: https://reloop.sh/dashboard/emails?status=bounced"));
	// Layout tables are read as blocks, not drawn.
	assert!(!text.contains(['─', '│']));
	assert!(text.lines().all(|l| l == l.trim_end()));
}
