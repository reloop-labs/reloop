//! Request and response bodies (`checkBody`, `checkResponse` in
//! `model/tools.model.ts`). Field order is the TS order.

use email_validation::{DisposableMatch, EvaluationResult, InputKind, SignalStatus, Verdict};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{js::js_number, score::CheckFlag};

#[derive(Debug, Deserialize, ToSchema)]
pub struct CheckBody {
	/// An email address or a bare domain.
	#[schema(min_length = 1, max_length = 400, example = "you@mailinator.com")]
	pub email: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
	Email,
	Domain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckVerdict {
	Invalid,
	Disposable,
	Risky,
	Deliverable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Signal {
	Pass,
	Fail,
	Warn,
	Neutral,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckSignals {
	pub syntax: Signal,
	pub disposable: Signal,
	pub role: Signal,
	pub free_provider: Signal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MatchKind {
	Exact,
	Wildcard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CheckDisposableMatch {
	pub kind: MatchKind,
	pub domain: String,
	/// Only on wildcard matches.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CheckResponse {
	/// The input after trimming and lowercasing.
	pub input: String,
	/// Whether the input parsed as an address or a bare domain.
	pub kind: Option<Kind>,
	/// Punycode domain used for the lookup.
	pub domain: Option<String>,
	/// Unicode form of the domain, when it differs.
	pub unicode_domain: Option<String>,
	pub verdict: CheckVerdict,
	pub is_valid_syntax: bool,
	/// Machine-readable reason the address failed to parse.
	pub syntax_failure: Option<String>,
	pub is_disposable: bool,
	pub disposable_match: Option<CheckDisposableMatch>,
	pub is_allowlisted: bool,
	pub is_role_address: bool,
	pub is_free_provider: bool,
	pub signals: CheckSignals,
	/// MX hosts for the domain, lowest priority first. Empty when the input is invalid, the domain has no MX, or DNS did not answer.
	pub mx_records: Vec<String>,
	/// How sure the engine is of the verdict, from 0 to 1.
	#[serde(serialize_with = "js_number")]
	pub confidence: f64,
	/// Probability-style risk, from 0 (safe) to 1 (block).
	#[serde(serialize_with = "js_number")]
	pub risk_score: f64,
	pub flags: Vec<CheckFlag>,
}

impl From<Verdict> for CheckVerdict {
	fn from(verdict: Verdict) -> Self {
		match verdict {
			Verdict::Invalid => Self::Invalid,
			Verdict::Disposable => Self::Disposable,
			Verdict::Risky => Self::Risky,
			Verdict::Deliverable => Self::Deliverable,
		}
	}
}

impl From<SignalStatus> for Signal {
	fn from(status: SignalStatus) -> Self {
		match status {
			SignalStatus::Pass => Self::Pass,
			SignalStatus::Fail => Self::Fail,
			SignalStatus::Warn => Self::Warn,
			SignalStatus::Neutral => Self::Neutral,
		}
	}
}

impl From<&DisposableMatch> for CheckDisposableMatch {
	fn from(matched: &DisposableMatch) -> Self {
		match matched {
			DisposableMatch::Exact { domain } => Self {
				kind: MatchKind::Exact,
				domain: domain.clone(),
				pattern: None,
			},
			DisposableMatch::Wildcard { domain, pattern } => Self {
				kind: MatchKind::Wildcard,
				domain: domain.clone(),
				pattern: Some(pattern.clone()),
			},
		}
	}
}

pub fn kind_of(result: &EvaluationResult) -> Option<Kind> {
	result.kind.map(|kind| match kind {
		InputKind::Email => Kind::Email,
		InputKind::Domain => Kind::Domain,
	})
}
