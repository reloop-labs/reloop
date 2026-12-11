//! Result types. Serialized field and enum names match the TypeScript
//! `EvaluationResult` exactly (camelCase fields, kebab-case failures).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SignalStatus {
	Pass,
	Fail,
	Warn,
	Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
	Invalid,
	Disposable,
	Risky,
	Deliverable,
}

impl Verdict {
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Invalid => "invalid",
			Self::Disposable => "disposable",
			Self::Risky => "risky",
			Self::Deliverable => "deliverable",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InputKind {
	Email,
	Domain,
}

/// How a domain matched the disposable catalogue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DisposableMatch {
	Exact { domain: String },
	Wildcard { domain: String, pattern: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyntaxFailure {
	Empty,
	NoDomain,
	MultipleAt,
	LocalPartEmpty,
	LocalPartTooLong,
	LocalPartInvalid,
	DomainTooLong,
	DomainInvalid,
	DomainSingleLabel,
	DomainLabelEmpty,
	DomainLabelTooLong,
	DomainLabelHyphen,
	TldInvalid,
}

impl SyntaxFailure {
	/// The TypeScript string for this failure (`"local-part-empty"`, ...).
	pub fn as_str(self) -> &'static str {
		match self {
			Self::Empty => "empty",
			Self::NoDomain => "no-domain",
			Self::MultipleAt => "multiple-at",
			Self::LocalPartEmpty => "local-part-empty",
			Self::LocalPartTooLong => "local-part-too-long",
			Self::LocalPartInvalid => "local-part-invalid",
			Self::DomainTooLong => "domain-too-long",
			Self::DomainInvalid => "domain-invalid",
			Self::DomainSingleLabel => "domain-single-label",
			Self::DomainLabelEmpty => "domain-label-empty",
			Self::DomainLabelTooLong => "domain-label-too-long",
			Self::DomainLabelHyphen => "domain-label-hyphen",
			Self::TldInvalid => "tld-invalid",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Signals {
	pub syntax: SignalStatus,
	pub disposable: SignalStatus,
	pub role: SignalStatus,
	pub free_provider: SignalStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluationResult {
	pub input: String,
	pub kind: Option<InputKind>,
	pub local_part: Option<String>,
	pub domain: Option<String>,
	pub unicode_domain: Option<String>,
	pub verdict: Verdict,
	pub is_valid_syntax: bool,
	pub syntax_failure: Option<SyntaxFailure>,
	pub is_disposable: bool,
	pub disposable_match: Option<DisposableMatch>,
	pub is_allowlisted: bool,
	pub is_role_address: bool,
	pub is_free_provider: bool,
	pub signals: Signals,
}
