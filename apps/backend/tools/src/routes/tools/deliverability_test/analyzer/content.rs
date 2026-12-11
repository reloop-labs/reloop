//! `check-rspamd.ts`: the Rspamd score and symbols our inbound hop stamped,
//! plus the spam-check content rules over the subject and body.

use super::super::{
	super::spam_check::rules::{Context, check_spam},
	js::{round_fixed, to_fixed},
	mime::ParsedEmail,
	report::{CategoryResult, CheckItem, CheckStatus},
};

/// `COMMON_RSPAMD_SYMBOLS`: (symbol, description).
const SYMBOLS: &[(&str, &str)] = &[
	(
		"HFILTER_HELO_BAREIP",
		"HELO command used a bare IP address rather than a fully qualified hostname.",
	),
	(
		"MID_CONTAINS_FROM",
		"Message-ID contains the sender From domain.",
	),
	(
		"MIME_GOOD",
		"Multipart structure and content-types are standard.",
	),
	("MX_GOOD", "Sender domain has healthy incoming MX records."),
	("R_SPF_ALLOW", "Rspamd verified SPF pass for sending IP."),
	("R_SPF_FAIL", "Rspamd detected SPF fail for sending IP."),
	(
		"R_SPF_SOFTFAIL",
		"Rspamd detected SPF softfail for sending IP.",
	),
	("R_DKIM_ALLOW", "Rspamd verified DKIM signature."),
	("R_DKIM_REJECT", "Rspamd detected invalid DKIM signature."),
	(
		"DMARC_POLICY_ALLOW",
		"DMARC verified with passing alignment.",
	),
	("DMARC_POLICY_REJECT", "DMARC failed with reject policy."),
	(
		"SUBJECT_ENDS_EXCLAIM",
		"Subject ends with '!', which can increase spam score.",
	),
	(
		"SUBJ_ALL_CAPS",
		"Subject line contains predominantly uppercase letters.",
	),
	(
		"BAYES_SPAM",
		"Bayesian engine scored message text as high spam probability.",
	),
	(
		"BAYES_HAM",
		"Bayesian engine scored message text as clean/ham.",
	),
	(
		"HTML_SHORT_LINK_IMG",
		"Image links with little surrounding body text trigger spam penalties.",
	),
];

pub fn check_content(email: &ParsedEmail) -> CategoryResult {
	let mut items = Vec::new();
	let mut total: f64 = 0.0;

	if let Some(score) = email.rspamd_score {
		let shown = to_fixed(score, 1);
		let symbols = email.rspamd_symbols.join(", ");
		if score <= 0.0 {
			items.push(
				CheckItem::new(
					"rspamd-clean",
					format!("Rspamd Spam Filter (Score: {shown})"),
					0.0,
					CheckStatus::Pass,
					format!("Rspamd classified email as clean (score: {shown} / threshold 5.0)."),
				)
				.details(vec![
					format!(
						"Action: {}",
						email.rspamd_action.as_deref().unwrap_or("no action")
					),
					if email.rspamd_symbols.is_empty() {
						"No suspicious symbols triggered.".into()
					} else {
						format!("Rules triggered: {symbols}")
					},
				]),
			);
		} else {
			let mark = -(4.0_f64).min(round_fixed(score * 0.6, 1));
			total += mark;
			items.push(
				CheckItem::new(
					"rspamd-penalty",
					format!("Rspamd Spam Filter (Score: {shown})"),
					mark,
					if score >= 5.0 {
						CheckStatus::Fail
					} else {
						CheckStatus::Warn
					},
					format!("Rspamd assigned a spam score of {shown} (threshold: 5.0)."),
				)
				.details(vec![
					format!(
						"Action: {}",
						email.rspamd_action.as_deref().unwrap_or("add header")
					),
					format!("Symbols: {symbols}"),
				])
				.recommendations(vec![
					"Review the triggered spam symbols below and adjust email phrasing or headers."
						.into(),
				]),
			);
		}
		for symbol in &email.rspamd_symbols {
			let Some((_, description)) = SYMBOLS.iter().find(|(name, _)| name == symbol) else {
				continue;
			};
			if ["FAIL", "SPAM", "CAPS", "EXCLAIM"]
				.iter()
				.any(|marker| symbol.contains(marker))
			{
				items.push(CheckItem::new(
					format!("symbol-{}", symbol.to_lowercase()),
					format!("Symbol: {symbol}"),
					0.0,
					CheckStatus::Warn,
					*description,
				));
			}
		}
	}

	let body = if email.text.is_empty() {
		email.html.as_str()
	} else {
		email.text.as_str()
	};
	let spam = check_spam(&email.subject, body);
	if spam.detected_triggers.is_empty() {
		items.push(CheckItem::new(
			"content-triggers-clean",
			"Spam Trigger Keywords (Clean)",
			0.0,
			CheckStatus::Pass,
			"No common high-risk spam keywords or deceptive phrases were detected.",
		));
	} else {
		let shown = &spam.detected_triggers[..spam.detected_triggers.len().min(6)];
		let penalty = -(2.5_f64).min(round_fixed(shown.len() as f64 * 0.4, 1));
		total += penalty;
		items.push(
			CheckItem::new(
				"content-triggers",
				format!(
					"Spam Trigger Keywords ({} found)",
					spam.detected_triggers.len()
				),
				penalty,
				if shown.len() > 3 {
					CheckStatus::Fail
				} else {
					CheckStatus::Warn
				},
				"Found words or phrases commonly associated with spam in the subject or body.",
			)
			.details(
				shown
					.iter()
					.map(|t| {
						let context = match t.context {
							Context::Subject => "subject",
							Context::Body => "body",
						};
						format!("• \"{}\" ({}, {context})", t.word, t.category_label)
					})
					.collect(),
			)
			.recommendations(spam.recommendations.iter().take(2).cloned().collect()),
		);
	}

	if spam.metrics.caps_percentage > 30 {
		total += -0.5;
		items.push(
			CheckItem::new(
				"content-caps",
				format!(
					"Excessive Capital Letters ({}%)",
					spam.metrics.caps_percentage
				),
				-0.5,
				CheckStatus::Warn,
				"High ratio of uppercase letters triggers SpamAssassin and Rspamd ALL_CAPS rules.",
			)
			.recommendations(vec!["Use standard sentence case.".into()]),
		);
	}

	let status = if total <= -2.0 {
		CheckStatus::Fail
	} else if total < 0.0 {
		CheckStatus::Warn
	} else {
		CheckStatus::Pass
	};
	CategoryResult {
		id: "content".into(),
		title: "Content & Spam Filter".into(),
		mark: total.max(-5.0),
		status,
		items,
	}
}
