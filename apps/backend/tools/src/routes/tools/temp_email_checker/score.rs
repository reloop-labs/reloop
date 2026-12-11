//! Confidence, risk score and flags (`check-score.ts`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckFlag {
	InvalidSyntax,
	DisposableDomain,
	WildcardDisposable,
	PublicInboxDetected,
	RoleBasedPrefix,
	FreeProvider,
	Allowlisted,
	NoMxRecords,
}

/// Outcome of the MX lookup (`MxStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MxStatus {
	Ok,
	Empty,
	Error,
	Skipped,
}

pub struct ScoringInput {
	pub is_valid_syntax: bool,
	pub is_disposable: bool,
	/// `disposableMatch?.kind === "wildcard"`.
	pub wildcard: bool,
	pub is_allowlisted: bool,
	pub is_role_address: bool,
	pub is_free_provider: bool,
	pub mx_status: MxStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckScore {
	pub confidence: f64,
	pub risk_score: f64,
	pub flags: Vec<CheckFlag>,
}

pub fn score_check(input: &ScoringInput) -> CheckScore {
	let (confidence, risk_score) = scores_for(input);
	CheckScore {
		confidence,
		risk_score,
		flags: collect_flags(input),
	}
}

fn collect_flags(input: &ScoringInput) -> Vec<CheckFlag> {
	let mut flags = Vec::new();
	if !input.is_valid_syntax {
		flags.push(CheckFlag::InvalidSyntax);
	}
	if input.is_disposable {
		flags.push(CheckFlag::DisposableDomain);
	}
	if input.wildcard {
		flags.push(CheckFlag::WildcardDisposable);
	}
	if input.is_disposable {
		flags.push(CheckFlag::PublicInboxDetected);
	}
	if input.is_role_address {
		flags.push(CheckFlag::RoleBasedPrefix);
	}
	if input.is_free_provider {
		flags.push(CheckFlag::FreeProvider);
	}
	if input.is_allowlisted {
		flags.push(CheckFlag::Allowlisted);
	}
	if input.mx_status == MxStatus::Empty {
		flags.push(CheckFlag::NoMxRecords);
	}
	flags
}

fn scores_for(input: &ScoringInput) -> (f64, f64) {
	if !input.is_valid_syntax {
		return (1.0, 1.0);
	}
	if input.is_disposable {
		return (0.999, if input.wildcard { 0.9 } else { 0.94 });
	}
	if input.mx_status == MxStatus::Empty {
		return (1.0, 1.0);
	}
	if input.is_role_address {
		return (0.85, 0.45);
	}
	if input.is_allowlisted {
		return (0.95, 0.08);
	}
	if input.is_free_provider {
		return (0.96, 0.12);
	}
	(0.99, 0.02)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn input(mx_status: MxStatus) -> ScoringInput {
		ScoringInput {
			is_valid_syntax: true,
			is_disposable: false,
			wildcard: false,
			is_allowlisted: false,
			is_role_address: false,
			is_free_provider: false,
			mx_status,
		}
	}

	/// `scoreCheck` vectors from `test/temp-email-checker.test.ts`.
	#[test]
	fn matches_the_ts_vectors() {
		let disposable = ScoringInput {
			is_disposable: true,
			..input(MxStatus::Ok)
		};
		assert_eq!(
			score_check(&disposable),
			CheckScore {
				confidence: 0.999,
				risk_score: 0.94,
				flags: vec![CheckFlag::DisposableDomain, CheckFlag::PublicInboxDetected],
			}
		);
		let role = ScoringInput {
			is_role_address: true,
			..input(MxStatus::Ok)
		};
		assert_eq!(
			score_check(&role),
			CheckScore {
				confidence: 0.85,
				risk_score: 0.45,
				flags: vec![CheckFlag::RoleBasedPrefix],
			}
		);
		let wildcard = ScoringInput {
			is_disposable: true,
			wildcard: true,
			..input(MxStatus::Empty)
		};
		let score = score_check(&wildcard);
		assert_eq!((score.confidence, score.risk_score), (0.999, 0.9));
		assert_eq!(
			score.flags,
			[
				CheckFlag::DisposableDomain,
				CheckFlag::WildcardDisposable,
				CheckFlag::PublicInboxDetected,
				CheckFlag::NoMxRecords
			]
		);
		assert_eq!(score_check(&input(MxStatus::Empty)).risk_score, 1.0);
		assert_eq!(score_check(&input(MxStatus::Error)).risk_score, 0.02);
		assert_eq!(
			serde_json::to_string(&CheckFlag::NoMxRecords).unwrap(),
			"\"NO_MX_RECORDS\""
		);
	}
}
