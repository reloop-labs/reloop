//! Disposable, role and free-provider detection for email addresses, a port
//! of `@reloop/email-validation` (`packages/email-validation`).
//!
//! Pure in-memory lookups: no network, no I/O. The vendored catalogue in
//! `packages/email-validation/data` is compiled into the binary, so the Rust
//! and TypeScript packages always read the same files, and the sets borrow
//! from the embedded text instead of allocating a `String` per domain.
//!
//! | Module | TypeScript original |
//! | --- | --- |
//! | [`catalogue`] | `catalogue.ts` |
//! | [`normalize`] | `normalize.ts` |
//! | [`syntax`] | `syntax.ts` |
//! | [`evaluate()`] | `evaluate.ts` |
//!
//! `evaluate` returns facts, not prose: callers own the wording.

pub mod catalogue;
pub mod normalize;
pub mod syntax;
mod types;

pub use catalogue::{
	Catalogue, DisposableLookup, catalogue, is_disposable_mx_host, is_disposable_mx_ip,
	is_free_provider, is_role_local_part, match_disposable, warm_catalogue,
};
pub use normalize::{ParsedInput, parse_input, strip_plus_tag};
pub use syntax::{validate_domain, validate_local_part};
pub use types::{
	DisposableMatch, EvaluationResult, InputKind, SignalStatus, Signals, SyntaxFailure, Verdict,
};

fn invalid(input: String, failure: SyntaxFailure) -> EvaluationResult {
	EvaluationResult {
		input,
		kind: None,
		local_part: None,
		domain: None,
		unicode_domain: None,
		verdict: Verdict::Invalid,
		is_valid_syntax: false,
		syntax_failure: Some(failure),
		is_disposable: false,
		disposable_match: None,
		is_allowlisted: false,
		is_role_address: false,
		is_free_provider: false,
		signals: Signals {
			syntax: SignalStatus::Fail,
			disposable: SignalStatus::Neutral,
			role: SignalStatus::Neutral,
			free_provider: SignalStatus::Neutral,
		},
	}
}

/// Evaluates an address or a bare domain against the built-in catalogue.
pub fn evaluate(raw: &str) -> EvaluationResult {
	evaluate_with(catalogue(), raw)
}

/// [`evaluate`] against a given catalogue (tests seed their own).
pub fn evaluate_with(catalogue: &Catalogue, raw: &str) -> EvaluationResult {
	let parsed = match parse_input(raw) {
		Ok(parsed) => parsed,
		Err((normalized, failure)) => return invalid(normalized, failure),
	};

	if let Some(local) = parsed.local_part.as_deref()
		&& let Some(failure) = validate_local_part(local)
	{
		return invalid(parsed.normalized_input, failure);
	}
	if let Some(failure) = validate_domain(&parsed.domain) {
		return invalid(parsed.normalized_input, failure);
	}

	let DisposableLookup {
		matched,
		allowlisted,
	} = catalogue.match_disposable(&parsed.domain);
	let disposable = matched.is_some();
	let free_provider = catalogue.is_free_provider(&parsed.domain);
	let role_address = parsed
		.local_part
		.as_deref()
		.is_some_and(|local| catalogue.is_role_local_part(strip_plus_tag(local)));

	let verdict = if disposable {
		Verdict::Disposable
	} else if role_address {
		Verdict::Risky
	} else {
		Verdict::Deliverable
	};

	EvaluationResult {
		input: parsed.normalized_input,
		kind: Some(parsed.kind),
		local_part: parsed.local_part,
		domain: Some(parsed.domain),
		unicode_domain: parsed.unicode_domain,
		verdict,
		is_valid_syntax: true,
		syntax_failure: None,
		is_disposable: disposable,
		disposable_match: matched,
		is_allowlisted: allowlisted,
		is_role_address: role_address,
		is_free_provider: free_provider,
		signals: Signals {
			syntax: SignalStatus::Pass,
			disposable: if disposable {
				SignalStatus::Fail
			} else {
				SignalStatus::Pass
			},
			role: if role_address {
				SignalStatus::Warn
			} else {
				SignalStatus::Pass
			},
			free_provider: if free_provider {
				SignalStatus::Neutral
			} else {
				SignalStatus::Pass
			},
		},
	}
}

#[cfg(test)]
mod tests;
