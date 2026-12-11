//! `score.ts`: 10 minus the category deductions, one decimal, and the
//! grade, verdict and wording that go with it.

use super::super::{
	super::temp_email_checker::js::iso_now,
	js::{round_fixed, slice16},
	mime::ParsedEmail,
	report::{
		Categories, CategoryResult, DeliverabilityReport, OrderedHeaders, Preview, ReportFrom,
		ReportTo, Verdict,
	},
};

pub struct Categorized {
	pub signature: CategoryResult,
	pub blacklists: CategoryResult,
	pub content: CategoryResult,
	pub body: CategoryResult,
	pub links: CategoryResult,
}

pub fn compute_score(email: &ParsedEmail, categories: Categorized) -> DeliverabilityReport {
	let deductions = categories.signature.mark
		+ categories.blacklists.mark
		+ categories.content.mark
		+ categories.body.mark
		+ categories.links.mark;
	let score = round_fixed((10.0 + deductions).clamp(0.0, 10.0), 1);

	let (grade, verdict, label, summary) = if score >= 9.0 {
		(
			if score >= 9.5 { "A+" } else { "A" },
			Verdict::InboxReady,
			"Inbox Ready (Excellent)",
			"Your email passed major authentication, blacklist, and content checks. It is in great shape for reliable inbox placement.",
		)
	} else if score >= 7.5 {
		(
			"B",
			Verdict::InboxReady,
			"Good Deliverability",
			"Your email has good overall fundamentals with minor issues that could be tightened to prevent landing in spam.",
		)
	} else if score >= 5.0 {
		(
			"C",
			Verdict::NeedsReview,
			"Needs Review (Risk of Spam)",
			"Several deliverability warnings were detected. Unaligned authentication or spam filter triggers may cause filtering in Gmail/Outlook.",
		)
	} else {
		(
			if score >= 3.0 { "D" } else { "F" },
			Verdict::HighRisk,
			"High Spam Risk / Rejected",
			"Critical issues found: missing or failing authentication, blacklist listings, or severe spam triggers.",
		)
	};

	DeliverabilityReport {
		score,
		grade: grade.into(),
		verdict,
		verdict_label: label.into(),
		summary: summary.into(),
		received_at: iso_now(),
		from: ReportFrom {
			address: email.from.address.clone(),
			name: email.from.name.clone(),
			domain: email.from.domain.clone(),
		},
		to: ReportTo {
			address: email.to.address.clone(),
			name: email.to.name.clone(),
		},
		subject: if email.subject.is_empty() {
			"(No Subject)".into()
		} else {
			email.subject.clone()
		},
		message_id: email.message_id.clone(),
		connecting_ip: email.connecting_ip.clone(),
		headers: OrderedHeaders(email.headers.clone()),
		categories: Categories {
			signature: categories.signature,
			blacklists: categories.blacklists,
			content: categories.content,
			body: categories.body,
			links: categories.links,
		},
		preview: Preview {
			text: (!email.text.is_empty()).then(|| slice16(&email.text, 500).to_string()),
			html_snippet: (!email.html.is_empty()).then(|| slice16(&email.html, 500).to_string()),
			has_html: !email.html.is_empty(),
			has_text: !email.text.is_empty(),
			has_attachments: !email.attachments.is_empty(),
			attachment_count: email.attachments.len(),
		},
	}
}
