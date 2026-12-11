//! Ported from `packages/email-validation/test/{evaluate,catalogue}.test.ts`.

use super::*;

#[test]
fn syntax_rejections_match_the_ts_package() {
	let long_local = format!("{}@example.com", "a".repeat(65));
	let long_label = format!("user@{}.com", "a".repeat(64));
	let rejected: &[(&str, &str)] = &[
		("", "empty"),
		("   ", "empty"),
		("@example.com", "local-part-empty"),
		("user@", "no-domain"),
		("a@b@example.com", "multiple-at"),
		("localhost", "domain-single-label"),
		("user@localhost", "domain-single-label"),
		(".user@example.com", "local-part-invalid"),
		("user.@example.com", "local-part-invalid"),
		("us..er@example.com", "local-part-invalid"),
		("user@.example.com", "domain-label-empty"),
		("user@example..com", "domain-label-empty"),
		("user@-example.com", "domain-label-hyphen"),
		("user@example-.com", "domain-label-hyphen"),
		("user@example.c", "tld-invalid"),
		("user@example.123", "tld-invalid"),
		(&long_local, "local-part-too-long"),
		(&long_label, "domain-label-too-long"),
	];
	for (input, failure) in rejected {
		let result = evaluate(input);
		assert_eq!(result.verdict, Verdict::Invalid, "{input}");
		assert!(!result.is_valid_syntax, "{input}");
		assert_eq!(
			result.syntax_failure.map(SyntaxFailure::as_str),
			Some(*failure),
			"{input}"
		);
	}
}

#[test]
fn accepts_rfc_5322_specials_and_the_64_char_boundary() {
	assert!(evaluate("a!#$%&'*+-/=?^_`{|}~b@example.org").is_valid_syntax);
	assert!(evaluate(&format!("{}@example.org", "a".repeat(64))).is_valid_syntax);
}

#[test]
fn invalid_input_reports_neutral_signals() {
	let result = evaluate("nonsense");
	assert_eq!(
		result.signals,
		Signals {
			syntax: SignalStatus::Fail,
			disposable: SignalStatus::Neutral,
			role: SignalStatus::Neutral,
			free_provider: SignalStatus::Neutral,
		}
	);
}

#[test]
fn normalisation() {
	let result = evaluate("  USER@Example.COM  ");
	assert_eq!(result.input, "user@example.com");
	assert_eq!(result.domain.as_deref(), Some("example.com"));
	assert_eq!(
		evaluate("mailto:user@example.org").domain.as_deref(),
		Some("example.org")
	);
	assert_eq!(
		evaluate("MAILTO:user@example.org").domain.as_deref(),
		Some("example.org")
	);
	assert_eq!(
		evaluate("<user@example.org>").domain.as_deref(),
		Some("example.org")
	);
	assert_eq!(
		evaluate("user@example.org.").domain.as_deref(),
		Some("example.org")
	);
}

#[test]
fn idn_domains_become_punycode() {
	let result = evaluate("user@münchen.de");
	assert_eq!(result.domain.as_deref(), Some("xn--mnchen-3ya.de"));
	assert_eq!(result.unicode_domain.as_deref(), Some("münchen.de"));
	assert_eq!(evaluate("user@example.org").unicode_domain, None);
	let puny = evaluate("user@xn--mnchen-3ya.de");
	assert_eq!(puny.domain.as_deref(), Some("xn--mnchen-3ya.de"));
	assert_eq!(puny.unicode_domain, None);
}

#[test]
fn input_kind() {
	let email = evaluate("user@example.org");
	assert_eq!(email.kind, Some(InputKind::Email));
	assert_eq!(email.local_part.as_deref(), Some("user"));
	let domain = evaluate("example.org");
	assert_eq!(domain.kind, Some(InputKind::Domain));
	assert_eq!(domain.local_part, None);
	assert!(!domain.is_role_address);
}

#[test]
fn disposable_detection() {
	let result = evaluate("someone@mailinator.com");
	assert_eq!(result.verdict, Verdict::Disposable);
	assert_eq!(
		result.disposable_match,
		Some(DisposableMatch::Exact {
			domain: "mailinator.com".into()
		})
	);
	assert_eq!(evaluate("guerrillamail.com").verdict, Verdict::Disposable);
	let clean = evaluate("someone@reloop.sh");
	assert!(!clean.is_disposable);
	assert_eq!(clean.verdict, Verdict::Deliverable);
	let allowlisted = evaluate("someone@example.com");
	assert!(allowlisted.is_allowlisted);
	assert!(!allowlisted.is_disposable);
	let role = evaluate("admin@mailinator.com");
	assert!(role.is_role_address);
	assert_eq!(role.verdict, Verdict::Disposable);
}

#[test]
fn role_and_free_provider_signals() {
	let support = evaluate("support@reloop.sh");
	assert!(support.is_role_address);
	assert_eq!(support.verdict, Verdict::Risky);
	assert_eq!(support.signals.role, SignalStatus::Warn);
	assert!(evaluate("support+billing@reloop.sh").is_role_address);
	assert_eq!(evaluate("alex@reloop.sh").verdict, Verdict::Deliverable);

	let gmail = evaluate("someone@gmail.com");
	assert!(gmail.is_free_provider);
	assert_eq!(gmail.verdict, Verdict::Deliverable);
	assert_eq!(gmail.signals.free_provider, SignalStatus::Neutral);
	assert_eq!(
		evaluate("someone@reloop.sh").signals.free_provider,
		SignalStatus::Pass
	);
}

fn seeded(wildcard: &str, allow: Option<&str>) -> Catalogue {
	let mut catalogue = Catalogue::default();
	catalogue.wildcards.insert(wildcard.to_string().into());
	if let Some(allow) = allow {
		catalogue.allowlist.insert(allow.to_string().into());
	}
	catalogue
}

#[test]
fn wildcards_match_on_label_boundaries() {
	let catalogue = seeded("throwaway.example", Some("real.throwaway.example"));
	for domain in [
		"throwaway.example",
		"inbox.throwaway.example",
		"a.b.c.throwaway.example",
	] {
		assert_eq!(
			catalogue.match_disposable(domain).matched,
			Some(DisposableMatch::Wildcard {
				domain: domain.into(),
				pattern: "*.throwaway.example".into()
			})
		);
	}
	assert_eq!(
		catalogue.match_disposable("notthrowaway.example").matched,
		None
	);
	assert_eq!(catalogue.match_disposable("other.example").matched, None);
	let allowed = catalogue.match_disposable("real.throwaway.example");
	assert!(allowed.allowlisted && allowed.matched.is_none());

	let result = evaluate_with(&catalogue, "user@inbox.throwaway.example");
	assert_eq!(result.verdict, Verdict::Disposable);
}

#[test]
fn embedded_catalogue() {
	let (domains, _) = warm_catalogue();
	assert!(domains > 100_000);
	assert!(match_disposable("nope.mailinator.com").matched.is_none());
	assert!(match_disposable("mailinator.com").matched.is_some());
	let contradictions: Vec<_> = catalogue()
		.free_providers
		.iter()
		.filter(|d| evaluate(&format!("someone@{d}")).is_disposable)
		.collect();
	assert!(contradictions.is_empty(), "{contradictions:?}");
}

#[test]
fn mx_fingerprinting() {
	for host in [
		"mail.guerrillamail.com",
		"mx1.1secmail.com",
		"smtp.yopmail.com",
		"mailinator.com",
		"MAILINATOR.com.",
	] {
		assert!(is_disposable_mx_host(host), "{host}");
	}
	for host in [
		"aspmx.l.google.com",
		"outlook-com.olc.protection.outlook.com",
		"mail.protonmail.ch",
		"inbound.reloop.sh",
		"",
	] {
		assert!(!is_disposable_mx_host(host), "{host}");
	}
	for ip in [
		"134.199.178.234",
		"178.162.170.166",
		"178.32.61.35",
		"23.239.11.30",
		"87.98.164.155",
	] {
		assert!(is_disposable_mx_ip(ip), "{ip}");
	}
	assert!(!is_disposable_mx_ip("142.250.190.26"));
	assert!(!is_disposable_mx_ip("127.0.0.1"));
}

#[test]
fn serializes_like_the_ts_result() {
	let value = serde_json::to_value(evaluate("support+x@mailinator.com")).unwrap();
	assert_eq!(value["verdict"], "disposable");
	assert_eq!(value["localPart"], "support+x");
	assert_eq!(value["disposableMatch"]["kind"], "exact");
	assert_eq!(value["signals"]["freeProvider"], "pass");
	let invalid = serde_json::to_value(evaluate("user@")).unwrap();
	assert_eq!(invalid["syntaxFailure"], "no-domain");
	assert_eq!(invalid["kind"], serde_json::Value::Null);
}

#[test]
fn never_panics_on_multibyte_input() {
	for input in [
		"ü",
		"üüüüüüüü@x.de",
		"<ü>",
		"mailtoü@x.de",
		"😀😀😀😀@ex.com",
		"<",
		">",
		"<>",
	] {
		let _ = evaluate(input);
	}
}
