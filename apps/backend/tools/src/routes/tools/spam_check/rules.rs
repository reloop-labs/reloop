//! The deterministic spam rules (`checkSpamController` in
//! `spam-check.controllers.ts`). Every pattern runs on the `regex` crate, so
//! scans are linear in the input whatever it contains.
//!
//! JS semantics kept: `/i` without `/u` folds ASCII only, `\b` is an ASCII
//! word boundary, `\s` is JS whitespace, and indexes and lengths count UTF-16
//! code units.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use utoipa::ToSchema;

use super::js::{Utf16Cursor, is_ws, len16, round, slice16, trim};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TriggerCategory {
	Urgency,
	Shady,
	Overpromise,
	Money,
	Outreach,
}

impl TriggerCategory {
	fn label(self) -> &'static str {
		match self {
			Self::Urgency => "Urgency",
			Self::Shady => "Shady & Deceptive",
			Self::Overpromise => "Overpromise & Hype",
			Self::Money => "Financial & Money",
			Self::Outreach => "Cold Outreach",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
	High,
	Medium,
	Low,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Context {
	Subject,
	Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum IssueCategory {
	TriggerWord,
	Subject,
	Link,
	Formatting,
	Compliance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
	InboxReady,
	NeedsReview,
	HighRisk,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DetectedTrigger {
	pub word: String,
	pub original_match: String,
	pub category: TriggerCategory,
	pub category_label: String,
	pub severity: Severity,
	pub start_index: usize,
	pub end_index: usize,
	pub context: Context,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamIssue {
	pub category: IssueCategory,
	pub severity: Severity,
	pub title: String,
	pub detail: String,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub recommendation: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Breakdown {
	pub subject_score: i64,
	pub content_score: i64,
	pub link_score: i64,
	pub formatting_score: i64,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
	pub word_count: usize,
	pub char_count: usize,
	pub subject_length: usize,
	pub link_count: usize,
	pub trigger_word_count: usize,
	pub caps_percentage: i64,
	pub reading_time_sec: i64,
}

#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct CategoryCounts {
	pub urgency: usize,
	pub shady: usize,
	pub overpromise: usize,
	pub money: usize,
	pub outreach: usize,
}

impl CategoryCounts {
	fn bump(&mut self, category: TriggerCategory) {
		let slot = match category {
			TriggerCategory::Urgency => &mut self.urgency,
			TriggerCategory::Shady => &mut self.shady,
			TriggerCategory::Overpromise => &mut self.overpromise,
			TriggerCategory::Money => &mut self.money,
			TriggerCategory::Outreach => &mut self.outreach,
		};
		*slot += 1;
	}
}

/// `spamCheckResponse`, in schema order.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SpamCheckResult {
	/// Overall spam/deliverability score from 0 to 100.
	pub score: i64,
	/// Letter grade (A+, A, B, C, D, F).
	pub grade: &'static str,
	pub verdict: Verdict,
	pub verdict_label: &'static str,
	pub breakdown: Breakdown,
	pub metrics: Metrics,
	pub category_counts: CategoryCounts,
	pub detected_triggers: Vec<DetectedTrigger>,
	pub issues: Vec<SpamIssue>,
	pub recommendations: Vec<String>,
}

struct Rule {
	pattern: Regex,
	category: TriggerCategory,
	severity: Severity,
	penalty: f64,
}

/// `/\b(?:alternatives)\b/gi` without `/u`: ASCII case folding and ASCII
/// word boundaries; `\s` inside an alternative means JS whitespace.
fn word_rule(alternatives: &str) -> Regex {
	let alternatives = alternatives.replace(r"\s", &format!("(?u:[{}])", super::js::WS_CLASS));
	Regex::new(&format!(r"(?i-u)\b(?:{alternatives})\b")).expect("valid trigger pattern")
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
	use Severity::*;
	use TriggerCategory::*;
	let rule = |alternatives: &str, category, severity, penalty: f64| Rule {
		pattern: word_rule(alternatives),
		category,
		severity,
		penalty,
	};
	vec![
		rule(
			"asap|as soon as possible|immediately|urgent|act now|hurry|last chance|final notice|final warning",
			Urgency,
			High,
			14.0,
		),
		rule(
			"expires tonight|limited time|time is running out|closing soon|don't delay",
			Urgency,
			High,
			12.0,
		),
		rule(
			"please answer|please reply|respond asap|please",
			Urgency,
			Medium,
			8.0,
		),
		rule("once you are done|take action", Urgency, Low, 6.0),
		rule(
			"dear friend|dearest|respected sir|dear beloved|greetings",
			Shady,
			High,
			16.0,
		),
		rule(
			"privately owned funds|private funds|offshore funds|inherited funds|funds",
			Shady,
			High,
			14.0,
		),
		rule(
			"financial consultant|investment consultant|beneficiary|confidential proposal|confidential investment proposal",
			Shady,
			High,
			16.0,
		),
		rule(
			"click below|click here|click the below|click the link|click button|click",
			Shady,
			High,
			12.0,
		),
		rule(
			"open immediately|do not delete|important notice|critical alert",
			Shady,
			High,
			15.0,
		),
		rule(
			"this isn't spam|not spam|opt in|opt-in|pre-approved|certified",
			Shady,
			Medium,
			10.0,
		),
		rule(
			"hidden|secret|loophole|hack|cheat|unlimited leads",
			Shady,
			Medium,
			10.0,
		),
		rule(
			"claim|claim your|claim now|redeem|winner|congratulations|you have won|chosen",
			Shady,
			High,
			16.0,
		),
		rule(
			r"guaranteed\s*\d+%\s*roi|guaranteed\s*\d+%|guaranteed|guarantee|100% guaranteed|risk[- ]free|no risk",
			Overpromise,
			High,
			16.0,
		),
		rule(
			"100% free|completely free|totally free|free trial|free access|free clothes|free gifts?|free",
			Overpromise,
			High,
			14.0,
		),
		rule(
			"miracle|cure|unbelievable|lifetime access|no catch",
			Overpromise,
			High,
			12.0,
		),
		rule(
			"no obligation|no strings attached|no credit card required",
			Overpromise,
			Medium,
			8.0,
		),
		rule(
			"best price|lowest price|double your|increase sales overnight",
			Overpromise,
			High,
			12.0,
		),
		rule(
			"finance projects|finance|make money|earn cash|extra income|cash bonus|fast cash|cash prize|cash",
			Money,
			High,
			15.0,
		),
		rule(
			"roi per annum|per annum|roi|crypto|bitcoin|wire transfer|bank account|payout|passive income",
			Money,
			High,
			14.0,
		),
		rule(
			r"cheap|discount|affordable|save \$\$\$|\$\$\$|cents on the dollar",
			Money,
			Medium,
			10.0,
		),
		rule(
			"pure profit|billion dollars|millionaire|financial freedom|financial",
			Money,
			Medium,
			8.0,
		),
		rule(
			"buy direct|order now|cheap meds|cialis|viagra",
			Outreach,
			High,
			25.0,
		),
		rule(
			"exclusive deal|special promotion|mass email",
			Outreach,
			Medium,
			8.0,
		),
	]
});

/// `/^(?:re:|fwd:|fw:)/i`.
static FAKE_REPLY: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i-u)^(?:re:|fwd:|fw:)").expect("valid pattern"));

/// `/[!?]{2,}/` or `/\${2,}/`.
static LOUD_PUNCTUATION: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"[!?]{2,}|\${2,}").expect("valid pattern"));

/// `/https?:\/\/[^\s"'<>]+/gi`.
static URL: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r#"(?i-u:https?://)[^{}"'<>]+"#,
		super::js::WS_CLASS
	))
	.expect("valid pattern")
});

const SUSPICIOUS_SHORTENERS: [&str; 8] = [
	"bit.ly",
	"tinyurl.com",
	"t.co",
	"is.gd",
	"buff.ly",
	"ow.ly",
	"rb.gy",
	"cutt.ly",
];

fn issue(
	category: IssueCategory,
	severity: Severity,
	title: impl Into<String>,
	detail: impl Into<String>,
	recommendation: &str,
) -> SpamIssue {
	SpamIssue {
		category,
		severity,
		title: title.into(),
		detail: detail.into(),
		recommendation: Some(recommendation.to_string()),
	}
}

/// `checkSpamController(subject, body)`.
pub fn check_spam(subject_input: &str, body_input: &str) -> SpamCheckResult {
	let subject = trim(subject_input);
	let body = trim(body_input);

	let mut detected_triggers = Vec::new();
	let mut category_counts = CategoryCounts::default();
	let mut issues = Vec::new();
	let mut subject_penalty = 0.0;
	let mut content_penalty = 0.0;
	let mut link_penalty = 0.0;
	let mut formatting_penalty = 0.0;

	for (text, context) in [(subject, Context::Subject), (body, Context::Body)] {
		for rule in RULES.iter() {
			let mut cursor = Utf16Cursor::new(text);
			for found in rule.pattern.find_iter(text) {
				let start = cursor.at(found.start());
				let end = cursor.at(found.end());
				detected_triggers.push(DetectedTrigger {
					word: found.as_str().to_string(),
					original_match: found.as_str().to_string(),
					category: rule.category,
					category_label: rule.category.label().to_string(),
					severity: rule.severity,
					start_index: start,
					end_index: end,
					context,
				});
				category_counts.bump(rule.category);
				match context {
					Context::Subject => subject_penalty += rule.penalty * 1.5,
					Context::Body => content_penalty += rule.penalty,
				}
			}
		}
	}

	let subject_length = len16(subject);
	if subject.is_empty() {
		subject_penalty += 20.0;
		issues.push(issue(
			IssueCategory::Subject,
			Severity::High,
			"Missing subject line",
			"Emails without subject lines are immediately classified as spam.",
			"Add a clear subject line.",
		));
	} else {
		if subject_length > 60 {
			subject_penalty += 8.0;
			issues.push(issue(
				IssueCategory::Subject,
				Severity::Low,
				"Subject line exceeds 60 characters",
				format!(
					"Length is {subject_length} chars. Mobile clients truncate after 40–50 chars."
				),
				"Shorten subject line to 30–50 characters.",
			));
		}
		if FAKE_REPLY.is_match(subject) {
			subject_penalty += 18.0;
			issues.push(issue(
				IssueCategory::Subject,
				Severity::High,
				"Deceptive 'Re:' or 'Fwd:' prefix detected",
				"False reply prefixes violate CAN-SPAM regulations and trigger spam filters.",
				"Remove artificial reply prefixes.",
			));
		}
		if LOUD_PUNCTUATION.is_match(subject) {
			subject_penalty += 12.0;
			issues.push(issue(
				IssueCategory::Subject,
				Severity::Medium,
				"Excessive punctuation in subject",
				"Multiple exclamation marks (!!!) or dollar signs ($$$) trigger penalties.",
				"Use standard single punctuation.",
			));
		}
	}

	let combined = format!("{subject}\n{body}");
	let mut link_count = 0;
	for url in URL.find_iter(&combined).map(|m| m.as_str()) {
		link_count += 1;
		let lower = url.to_lowercase();
		if lower.starts_with("http://") {
			link_penalty += 10.0;
			issues.push(issue(
				IssueCategory::Link,
				Severity::Medium,
				"Insecure HTTP link found",
				format!("Link \"{}...\" uses unencrypted HTTP.", slice16(url, 30)),
				"Upgrade all links to HTTPS.",
			));
		}
		if let Some(shortener) = SUSPICIOUS_SHORTENERS.iter().find(|s| lower.contains(*s)) {
			link_penalty += 18.0;
			issues.push(issue(
				IssueCategory::Link,
				Severity::High,
				format!("URL Shortener detected ({shortener})"),
				"Spam filters heavily penalize generic link shorteners like bit.ly.",
				"Use direct branded domain links.",
			));
		}
	}

	let word_count = body.split(is_ws).filter(|w| !w.is_empty()).count();
	let char_count = len16(body);

	let letters = body.bytes().filter(u8::is_ascii_alphabetic).count();
	let mut caps_percentage = 0;
	if letters > 15 {
		let upper = body.bytes().filter(u8::is_ascii_uppercase).count();
		caps_percentage = round(upper as f64 / letters as f64 * 100.0) as i64;
		if caps_percentage > 30 {
			formatting_penalty += 14.0;
			issues.push(issue(
				IssueCategory::Formatting,
				Severity::High,
				format!("Excessive uppercase letters in body ({caps_percentage}%)"),
				"Triggers SpamAssassin BODY_ALL_CAPS rules.",
				"Convert text to natural sentence case.",
			));
		}
	}

	let category_score = |max: f64, penalty: f64| round(max - penalty).max(0.0) as i64;
	let subject_score = category_score(25.0, subject_penalty);
	let content_score = category_score(35.0, content_penalty);
	let link_score = category_score(20.0, link_penalty);
	let formatting_score = category_score(20.0, formatting_penalty);
	let score = (subject_score + content_score + link_score + formatting_score).clamp(0, 100);

	let (verdict, verdict_label, grade) = if score >= 85 {
		(
			Verdict::InboxReady,
			"Inbox Ready",
			if score >= 95 { "A+" } else { "A" },
		)
	} else if score >= 60 {
		(
			Verdict::NeedsReview,
			"Needs Review",
			if score >= 75 { "B" } else { "C" },
		)
	} else {
		(
			Verdict::HighRisk,
			"Poor (Spam Risk)",
			if score >= 40 { "D" } else { "F" },
		)
	};

	let recommendations = if issues.is_empty() {
		vec!["Email is clean. Keep your domain SPF, DKIM, and DMARC aligned.".to_string()]
	} else {
		issues
			.iter()
			.take(4)
			.filter_map(|issue| issue.recommendation.clone())
			.collect()
	};

	let trigger_word_count = detected_triggers.len();
	SpamCheckResult {
		score,
		grade,
		verdict,
		verdict_label,
		breakdown: Breakdown {
			subject_score,
			content_score,
			link_score,
			formatting_score,
		},
		metrics: Metrics {
			word_count,
			char_count,
			subject_length,
			link_count,
			trigger_word_count,
			caps_percentage,
			reading_time_sec: round(word_count as f64 / 3.5).max(2.0) as i64,
		},
		category_counts,
		detected_triggers,
		issues,
		recommendations,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::Value;

	use super::*;

	/// `testdata/golden.json`: `checkSpamController` outputs recorded from the
	/// TS service (see `testdata/golden.json`) for fixed inputs.
	#[test]
	fn matches_the_ts_outputs() {
		let cases: Vec<Value> = serde_json::from_str(include_str!("testdata/golden.json")).unwrap();
		assert!(cases.len() >= 10);
		for case in cases {
			let subject = case["subject"].as_str().unwrap();
			let body = case["body"].as_str().unwrap();
			let got = serde_json::to_string(&check_spam(subject, body)).unwrap();
			let want = serde_json::to_string(&case["result"]).unwrap();
			assert_eq!(got, want, "subject={subject:?} body={body:?}");
		}
	}

	#[test]
	fn word_boundaries_and_case_are_ascii_only() {
		// "ſ" (long s) folds to "s" in Unicode; JS `/i` without `/u` keeps it apart.
		assert_eq!(check_spam("Hello", "ſecret").metrics.trigger_word_count, 0);
		assert_eq!(check_spam("Hello", "SECRET").metrics.trigger_word_count, 1);
		// "é" is not a JS word character, so "éfree" still has a boundary.
		assert_eq!(check_spam("Hello", "éfree").metrics.trigger_word_count, 1);
	}

	#[test]
	fn large_adversarial_input_is_fast() {
		let body = "click ".repeat(8000) + &"a".repeat(2000);
		let started = std::time::Instant::now();
		let result = check_spam(&"!?".repeat(400), &body);
		assert_eq!(result.metrics.trigger_word_count, 8000);
		assert_eq!(result.breakdown.content_score, 0);
		assert!(started.elapsed() < std::time::Duration::from_secs(2));

		// Non-ASCII text: UTF-16 offsets are tracked incrementally.
		let body = "é click ".repeat(6000);
		let started = std::time::Instant::now();
		let result = check_spam("Hi", &body);
		assert_eq!(result.metrics.trigger_word_count, 6000);
		assert_eq!(result.detected_triggers[1].start_index, 10);
		assert!(started.elapsed() < std::time::Duration::from_secs(2));
	}
}
