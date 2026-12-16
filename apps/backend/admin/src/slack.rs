//! Slack alerts for operators (`services/slack/slack.service.ts`): new
//! sign-ups, domains added, support messages and suspected abuse, posted to
//! incoming webhooks as Block Kit messages.
//!
//! Every `send_*` returns whether Slack accepted the post and never fails:
//! an alert must not break the action that triggered it. User-supplied text
//! is escaped (`&`, `<`, `>`) so it cannot form Slack links or mentions.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::config::Config;

/// `SlackSupportAlertInput`.
#[derive(Debug, Clone)]
pub struct SupportAlert {
	pub conversation_id: String,
	pub user_name: Option<String>,
	pub user_email: Option<String>,
	pub org_name: Option<String>,
	pub org_id: Option<String>,
	pub body: String,
}

/// `SlackSigninAlertInput`.
#[derive(Debug, Clone, Default)]
pub struct SigninAlert {
	pub email: String,
	pub full_name: String,
	pub user_id: Option<String>,
	pub is_new_user: bool,
	pub browser: Option<String>,
	pub os: Option<String>,
	pub ip: Option<String>,
	pub location: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AbuseSeverity {
	Medium,
	High,
}

impl AbuseSeverity {
	fn as_str(self) -> &'static str {
		match self {
			Self::Medium => "medium",
			Self::High => "high",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AbuseAction {
	Blocked,
	Allowed,
}

impl AbuseAction {
	fn as_str(self) -> &'static str {
		match self {
			Self::Blocked => "blocked",
			Self::Allowed => "allowed",
		}
	}
}

/// `SlackAbuseAlertInput`.
#[derive(Debug, Clone)]
pub struct AbuseAlert {
	pub organization_id: String,
	pub email_log_id: Option<String>,
	pub from_email: String,
	pub subject: String,
	pub recipient_count: i64,
	pub severity: AbuseSeverity,
	pub reasons: Vec<String>,
	pub action: AbuseAction,
	pub org_name: Option<String>,
	/// The send check found strong phishing evidence.
	pub strong_evidence: bool,
	/// Machine evidence codes (`credential_form`, `dbl_link:<host>:<code>`).
	pub evidence: Vec<String>,
	/// The organization was restricted automatically because of this event
	/// (the internal reason).
	pub auto_restricted: Option<String>,
}

/// `SlackDomainAddedAlertInput`.
#[derive(Debug, Clone, Default)]
pub struct DomainAddedAlert {
	pub domain: String,
	pub domain_id: String,
	pub org_name: Option<String>,
	pub org_id: Option<String>,
	pub user_name: Option<String>,
	pub user_email: Option<String>,
	pub restored: bool,
}

/// The webhook URLs and the console base for links. An empty URL disables
/// that alert.
pub struct Slack {
	pub http: reqwest::Client,
	/// `SLACK_WEBHOOK_URL`: sign-in and domain-added alerts.
	pub webhook_url: String,
	/// `SLACK_SUPPORT_WEBHOOK_URL || SLACK_WEBHOOK_URL`.
	pub support_webhook_url: String,
	/// `SLACK_ALERTS_WEBHOOK_URL || SLACK_WEBHOOK_URL`.
	pub alerts_webhook_url: String,
	/// `CONSOLE_BASE_URL` without trailing slashes.
	pub console_base_url: String,
}

fn or_fallback(url: &str, fallback: &str) -> String {
	if url.is_empty() { fallback } else { url }.to_string()
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'-')
	.remove(b'_')
	.remove(b'.')
	.remove(b'!')
	.remove(b'~')
	.remove(b'*')
	.remove(b'\'')
	.remove(b'(')
	.remove(b')');

fn encode(value: &str) -> String {
	utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// `escapeSlackText`.
pub fn escape(text: &str) -> String {
	text.replace('&', "&amp;")
		.replace('<', "&lt;")
		.replace('>', "&gt;")
}

/// `cleanConsoleUrl`.
fn clean_base(base: &str) -> &str {
	base.trim_end_matches('/')
}

/// A non-empty string, like a JS truthiness check on `string | null`.
fn present(value: Option<&str>) -> Option<&str> {
	value.filter(|v| !v.is_empty())
}

/// The first `max` characters (JS `slice` on code units; characters here so
/// a multi-byte character is never split).
fn take_chars(text: &str, max: usize) -> String {
	text.chars().take(max).collect()
}

fn header_block(text: &str) -> Value {
	json!({ "type": "header", "text": { "type": "plain_text", "text": text, "emoji": true } })
}

fn field(text: String) -> Value {
	json!({ "type": "mrkdwn", "text": text })
}

fn button(text: &str, url: String) -> Value {
	json!({
		"type": "button",
		"text": { "type": "plain_text", "text": text, "emoji": true },
		"url": url,
		"style": "primary",
	})
}

/// `*User:*\nName (<mailto:email|email>)`.
fn user_field(name: &str, email: &str) -> Value {
	let email = escape(email);
	field(format!(
		"*User:*\n{} (<mailto:{email}|{email}>)",
		escape(name)
	))
}

/// `buildSupportSlackPayload`.
pub fn support_payload(input: &SupportAlert, console_base_url: &str) -> Value {
	let base = clean_base(console_base_url);
	let thread_url = format!(
		"{base}/console/support?c={}",
		encode(&input.conversation_id)
	);
	let name = present(input.user_name.as_deref()).unwrap_or("Customer");
	let email = present(input.user_email.as_deref()).unwrap_or("No email");
	let org_id = present(input.org_id.as_deref());
	let org = match present(input.org_name.as_deref()) {
		Some(org_name) => match org_id {
			Some(id) => format!("{org_name} ({id})"),
			None => org_name.to_string(),
		},
		None => org_id.unwrap_or("Personal").to_string(),
	};
	let snippet = if input.body.chars().count() > 500 {
		format!("{}...", take_chars(&input.body, 497))
	} else {
		input.body.clone()
	};

	json!({
		"text": escape(&format!("💬 Support message from {name} ({email}): {snippet}")),
		"blocks": [
			header_block("💬 New Customer Support Message"),
			{
				"type": "section",
				"fields": [
					user_field(name, email),
					field(format!("*Organization:*\n{}", escape(&org))),
				],
			},
			{
				"type": "section",
				"text": {
					"type": "mrkdwn",
					"text": format!("*Message:*\n> {}", escape(&snippet).replace('\n', "\n> ")),
				},
			},
			{ "type": "actions", "elements": [button("Open Support Desk ↗", thread_url)] },
		],
	})
}

/// `buildSigninSlackPayload`.
pub fn signin_payload(input: &SigninAlert, console_base_url: &str) -> Value {
	let base = clean_base(console_base_url);
	let name = if input.full_name.is_empty() {
		"User"
	} else {
		&input.full_name
	};
	let email = if input.email.is_empty() {
		"No email"
	} else {
		&input.email
	};
	let header = if input.is_new_user {
		"👋 New user signed in"
	} else {
		"🔑 User signed in"
	};
	let user_url = match present(input.user_id.as_deref()) {
		Some(id) => format!("{base}/console/users/{}", encode(id)),
		None => format!("{base}/console/users?q={}", encode(email)),
	};

	let mut fields = vec![user_field(name, email)];
	if let Some(browser) = present(input.browser.as_deref()) {
		fields.push(field(format!("*Browser:*\n{}", escape(browser))));
	}
	if let Some(os) = present(input.os.as_deref()) {
		fields.push(field(format!("*OS:*\n{}", escape(os))));
	}
	if let Some(ip) = present(input.ip.as_deref()) {
		fields.push(field(format!("*IP:*\n`{}`", escape(ip))));
	}
	if let Some(location) = present(input.location.as_deref()) {
		fields.push(field(format!("*Location:*\n{}", escape(location))));
	}

	json!({
		"text": escape(&format!("{header}: {name} ({email})")),
		"blocks": [
			header_block(header),
			{ "type": "section", "fields": fields },
			{ "type": "actions", "elements": [button("Open in Console ↗", user_url)] },
		],
	})
}

/// `buildDomainAddedSlackPayload`.
pub fn domain_added_payload(input: &DomainAddedAlert, console_base_url: &str) -> Value {
	let base = clean_base(console_base_url);
	let header = if input.restored {
		"🌐 Domain restored"
	} else {
		"🌐 Domain added"
	};
	let org_id = present(input.org_id.as_deref());
	let org = match present(input.org_name.as_deref()) {
		Some(org_name) => match org_id {
			Some(id) => format!("{org_name} ({id})"),
			None => org_name.to_string(),
		},
		None => org_id.unwrap_or("Unknown organization").to_string(),
	};
	let user_name = present(input.user_name.as_deref());
	let user_email = present(input.user_email.as_deref());
	let added_by = (user_name.is_some() || user_email.is_some()).then(|| {
		let name = user_name.unwrap_or("User");
		match user_email {
			Some(email) => format!("{name} ({email})"),
			None => name.to_string(),
		}
	});

	let mut fields = vec![
		field(format!("*Domain:*\n`{}`", escape(&input.domain))),
		field(format!("*Organization:*\n{}", escape(&org))),
	];
	if let Some(added_by) = &added_by {
		fields.push(field(format!("*Added by:*\n{}", escape(added_by))));
	}
	let mut actions = vec![button(
		"Open domain ↗",
		format!("{base}/console/domains?q={}", encode(&input.domain)),
	)];
	if let Some(id) = org_id {
		actions.push(button(
			"Open organization ↗",
			format!("{base}/console/organizations/{}", encode(id)),
		));
	}

	json!({
		"text": escape(&format!("{header}: {} ({org})", input.domain)),
		"blocks": [
			header_block(header),
			{ "type": "section", "fields": fields },
			{ "type": "actions", "elements": actions },
		],
	})
}

/// `buildAbuseSlackPayload`.
pub fn abuse_payload(input: &AbuseAlert, console_base_url: &str) -> Value {
	let base = clean_base(console_base_url);
	let header = match (&input.auto_restricted, input.action) {
		(Some(_), _) => "Organization auto-restricted for phishing",
		(None, AbuseAction::Blocked) => "Blocked suspected scam send",
		(None, AbuseAction::Allowed) => "Review suspected scam send",
	};
	let org = match present(input.org_name.as_deref()) {
		Some(org_name) => format!("{org_name} ({})", input.organization_id),
		None => input.organization_id.clone(),
	};
	let emails_url = match present(input.email_log_id.as_deref()) {
		Some(id) => format!("{base}/console/emails?emailId={}", encode(id)),
		None => format!("{base}/console/emails"),
	};
	let org_url = format!(
		"{base}/console/organizations/{}",
		encode(&input.organization_id)
	);
	let reasons = if input.reasons.is_empty() {
		"n/a".to_string()
	} else {
		input.reasons.join(", ")
	};
	let subject = if input.subject.is_empty() {
		"(none)"
	} else {
		&input.subject
	};

	json!({
		"text": escape(&format!("{header}: {} ({org})", input.from_email)),
		"blocks": [
			header_block(header),
			{
				"type": "section",
				"fields": [
					field(format!("*From:*\n{}", escape(&input.from_email))),
					field(format!("*Organization:*\n{}", escape(&org))),
					field(format!("*Subject:*\n{}", escape(subject))),
					field(format!("*Recipients:*\n{}", input.recipient_count)),
					field(format!(
						"*Severity:*\n{} / {}",
						input.severity.as_str(),
						input.action.as_str()
					)),
					field(format!("*Signals:*\n{}", escape(&reasons))),
				],
			},
			abuse_escalation_block(input),
			{
				"type": "actions",
				"elements": [
					button("Open email ↗", emails_url),
					button("Open organization ↗", org_url),
				],
			},
		],
	})
}

/// The evidence and escalation lines under an abuse alert's fields.
fn abuse_escalation_block(input: &AbuseAlert) -> Value {
	let evidence = if input.evidence.is_empty() {
		"none".to_string()
	} else {
		input
			.evidence
			.iter()
			.take(10)
			.map(String::as_str)
			.collect::<Vec<_>>()
			.join(", ")
	};
	let strong = if input.strong_evidence { "yes" } else { "no" };
	let escalation = match &input.auto_restricted {
		Some(reason) => format!("Auto-restricted: {reason}"),
		None => "Not restricted".to_string(),
	};
	json!({
		"type": "section",
		"text": {
			"type": "mrkdwn",
			"text": escape(&format!(
				"*Strong evidence:* {strong}\n*Evidence:* {evidence}\n*Action:* {escalation}"
			)),
		},
	})
}

impl Slack {
	pub fn new(http: reqwest::Client, config: &Config) -> Self {
		Self {
			http,
			webhook_url: config.slack_webhook_url.clone(),
			support_webhook_url: or_fallback(
				&config.slack_support_webhook_url,
				&config.slack_webhook_url,
			),
			alerts_webhook_url: or_fallback(
				&config.slack_alerts_webhook_url,
				&config.slack_webhook_url,
			),
			console_base_url: config.console_base_url.trim_end_matches('/').to_string(),
		}
	}

	/// `postToSlack`: whether the webhook answered 2xx. The URL is never
	/// logged (it is the webhook's secret).
	async fn post(&self, url: &str, payload: &Value) -> bool {
		if url.is_empty() {
			return false;
		}
		match self.http.post(url).json(payload).send().await {
			Ok(response) if response.status().is_success() => true,
			Ok(response) => {
				let status = response.status().as_u16();
				let body = response.text().await.unwrap_or_default();
				tracing::error!(
					status,
					body = %take_chars(&body, 500),
					"Slack webhook POST returned non-2xx status"
				);
				false
			}
			Err(error) => {
				tracing::error!(
					error = %error.without_url(),
					"Failed to post message to Slack webhook"
				);
				false
			}
		}
	}

	/// `sendSlackSupportNotification`.
	pub async fn send_support(&self, alert: &SupportAlert) -> bool {
		if self.support_webhook_url.is_empty() {
			tracing::debug!(
				conversation_id = %alert.conversation_id,
				"Slack support webhook not configured, skipping notification"
			);
			return false;
		}
		let payload = support_payload(alert, &self.console_base_url);
		self.post(&self.support_webhook_url, &payload).await
	}

	/// `sendSlackSigninNotification`.
	pub async fn send_signin(&self, alert: &SigninAlert) -> bool {
		if self.webhook_url.is_empty() {
			tracing::debug!(
				email = %alert.email,
				"Slack webhook not configured, skipping sign-in notification"
			);
			return false;
		}
		let payload = signin_payload(alert, &self.console_base_url);
		self.post(&self.webhook_url, &payload).await
	}

	/// `sendSlackDomainAddedNotification`.
	pub async fn send_domain_added(&self, alert: &DomainAddedAlert) -> bool {
		if self.webhook_url.is_empty() {
			tracing::debug!(
				domain = %alert.domain,
				domain_id = %alert.domain_id,
				"Slack webhook not configured, skipping domain-added notification"
			);
			return false;
		}
		let payload = domain_added_payload(alert, &self.console_base_url);
		self.post(&self.webhook_url, &payload).await
	}

	/// `sendSlackAbuseNotification`.
	pub async fn send_abuse(&self, alert: &AbuseAlert) -> bool {
		if self.alerts_webhook_url.is_empty() {
			tracing::debug!(
				organization_id = %alert.organization_id,
				"Slack alerts webhook not configured, skipping abuse notification"
			);
			return false;
		}
		let payload = abuse_payload(alert, &self.console_base_url);
		self.post(&self.alerts_webhook_url, &payload).await
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{Arc, Mutex};

	use axum::{Json, Router, extract::State, http::StatusCode, routing::post};

	use super::*;

	const BASE: &str = "https://reloop.sh";

	fn text(value: &Value) -> &str {
		value.as_str().unwrap()
	}

	fn support(user_name: &str, body: &str) -> SupportAlert {
		SupportAlert {
			conversation_id: "conv_12345".into(),
			user_name: Some(user_name.into()),
			user_email: Some("jane@example.com".into()),
			org_name: None,
			org_id: None,
			body: body.into(),
		}
	}

	#[test]
	fn support_payload_has_user_org_message_and_console_button() {
		let mut input = support("Jane Doe", "Need help configuring DNS records");
		input.org_name = Some("Acme Corp".into());
		input.org_id = Some("org_12345".into());
		let payload = support_payload(&input, "https://reloop.sh//");

		assert!(text(&payload["text"]).contains("Jane Doe"));
		let blocks = payload["blocks"].as_array().unwrap();
		assert_eq!(blocks.len(), 4);
		assert_eq!(blocks[0]["type"], "header");
		assert_eq!(blocks[1]["type"], "section");
		let user = text(&blocks[1]["fields"][0]["text"]);
		assert!(user.contains("Jane Doe"));
		assert!(user.contains("mailto:jane@example.com"));
		assert!(text(&blocks[1]["fields"][1]["text"]).contains("Acme Corp (org_12345)"));
		assert!(text(&blocks[2]["text"]["text"]).contains("Need help configuring DNS records"));
		assert_eq!(
			blocks[3]["elements"][0]["url"],
			"https://reloop.sh/console/support?c=conv_12345"
		);
	}

	#[test]
	fn support_payload_escapes_names_and_bodies() {
		let payload = support_payload(
			&support(
				"Jane <Hacker> & Co",
				"Testing <script>alert(1)</script> & special chars\nline two",
			),
			BASE,
		);
		let message = text(&payload["blocks"][2]["text"]["text"]);
		assert!(message.contains("&lt;script&gt;"));
		assert!(message.contains("&amp;"));
		assert!(message.contains("\n> line two"));
		// The notification fallback is escaped too, so `<!channel>` cannot ping.
		let fallback = text(&payload["text"]);
		assert!(fallback.contains("&lt;script&gt;"));
		assert!(!fallback.contains('<'));
		assert!(
			text(&payload["blocks"][1]["fields"][0]["text"])
				.contains("Jane &lt;Hacker&gt; &amp; Co")
		);
	}

	#[test]
	fn support_payload_defaults_and_truncates() {
		let mut input = support("", &"é".repeat(600));
		input.user_email = None;
		let payload = support_payload(&input, BASE);
		let summary = text(&payload["text"]);
		assert!(summary.starts_with("💬 Support message from Customer (No email): "));
		assert!(summary.ends_with(&format!("{}...", "é".repeat(497))));
		assert!(text(&payload["blocks"][1]["fields"][1]["text"]).ends_with("Personal"));
	}

	#[test]
	fn signin_payload_for_a_returning_user_links_the_users_search() {
		let payload = signin_payload(
			&SigninAlert {
				email: "jane@example.com".into(),
				full_name: "Jane Doe".into(),
				browser: Some("Chrome 128".into()),
				os: Some("macOS".into()),
				ip: Some("203.0.113.10".into()),
				location: Some("San Francisco, US".into()),
				..Default::default()
			},
			BASE,
		);
		let summary = text(&payload["text"]);
		assert!(summary.contains("User signed in"));
		assert!(summary.contains("Jane Doe"));
		assert!(summary.contains("jane@example.com"));
		assert_eq!(payload["blocks"][0]["text"]["text"], "🔑 User signed in");
		let fields = payload["blocks"][1]["fields"].as_array().unwrap();
		assert!(text(&fields[0]["text"]).contains("mailto:jane@example.com"));
		assert!(
			fields
				.iter()
				.any(|f| text(&f["text"]).contains("Chrome 128"))
		);
		assert!(
			fields
				.iter()
				.any(|f| text(&f["text"]).contains("203.0.113.10"))
		);
		assert_eq!(
			payload["blocks"][2]["elements"][0]["url"],
			"https://reloop.sh/console/users?q=jane%40example.com"
		);
	}

	#[test]
	fn signin_payload_for_a_new_user_links_the_user_hub() {
		let payload = signin_payload(
			&SigninAlert {
				email: "new@example.com".into(),
				full_name: "New User".into(),
				user_id: Some("user_abc".into()),
				is_new_user: true,
				..Default::default()
			},
			BASE,
		);
		assert_eq!(
			payload["blocks"][0]["text"]["text"],
			"👋 New user signed in"
		);
		assert_eq!(
			payload["blocks"][2]["elements"][0]["url"],
			"https://reloop.sh/console/users/user_abc"
		);
		assert_eq!(payload["blocks"][1]["fields"].as_array().unwrap().len(), 1);
	}

	#[test]
	fn signin_payload_escapes_fields() {
		let payload = signin_payload(
			&SigninAlert {
				email: "jane@example.com".into(),
				full_name: "Jane <Hacker> & Co".into(),
				browser: Some("Chrome <script>".into()),
				..Default::default()
			},
			BASE,
		);
		let fields = payload["blocks"][1]["fields"].as_array().unwrap();
		assert!(text(&fields[0]["text"]).contains("Jane &lt;Hacker&gt; &amp; Co"));
		assert!(
			fields
				.iter()
				.any(|f| text(&f["text"]).contains("&lt;script&gt;"))
		);
	}

	#[test]
	fn domain_payload_has_org_adder_and_buttons() {
		let payload = domain_added_payload(
			&DomainAddedAlert {
				domain: "acme.com".into(),
				domain_id: "domain_123".into(),
				org_name: Some("Acme Corp".into()),
				org_id: Some("org_12345".into()),
				user_name: Some("Jane Doe".into()),
				user_email: Some("jane@acme.com".into()),
				restored: false,
			},
			BASE,
		);
		let summary = text(&payload["text"]);
		assert!(summary.contains("Domain added"));
		assert!(summary.contains("acme.com"));
		assert!(summary.contains("Acme Corp (org_12345)"));
		assert_eq!(payload["blocks"][0]["text"]["text"], "🌐 Domain added");
		let fields = &payload["blocks"][1]["fields"];
		assert!(text(&fields[0]["text"]).contains("acme.com"));
		assert!(text(&fields[1]["text"]).contains("Acme Corp (org_12345)"));
		assert!(text(&fields[2]["text"]).contains("Jane Doe (jane@acme.com)"));
		let actions = &payload["blocks"][2]["elements"];
		assert_eq!(
			actions[0]["url"],
			"https://reloop.sh/console/domains?q=acme.com"
		);
		assert_eq!(
			actions[1]["url"],
			"https://reloop.sh/console/organizations/org_12345"
		);
	}

	#[test]
	fn domain_payload_for_a_restored_domain() {
		let payload = domain_added_payload(
			&DomainAddedAlert {
				domain: "restored.com".into(),
				domain_id: "domain_456".into(),
				org_id: Some("org_456".into()),
				restored: true,
				..Default::default()
			},
			BASE,
		);
		assert!(text(&payload["text"]).contains("Domain restored"));
		assert_eq!(payload["blocks"][0]["text"]["text"], "🌐 Domain restored");
		// No adder field without a name or email.
		assert_eq!(payload["blocks"][1]["fields"].as_array().unwrap().len(), 2);
	}

	#[test]
	fn abuse_payload_links_the_email_and_organization() {
		let payload = abuse_payload(
			&AbuseAlert {
				organization_id: "org_scam".into(),
				email_log_id: Some("eml_123".into()),
				from_email: "crypto.non-custodial-wallets@cve.patch-security.to".into(),
				subject: "CVE-2026-48291".into(),
				recipient_count: 1,
				severity: AbuseSeverity::High,
				reasons: vec!["sms_gateway".into()],
				action: AbuseAction::Blocked,
				org_name: Some("Mriam Corporation".into()),
				strong_evidence: false,
				evidence: Vec::new(),
				auto_restricted: None,
			},
			BASE,
		);
		let summary = text(&payload["text"]);
		assert!(summary.contains("Blocked suspected scam send"));
		assert!(summary.contains("Mriam Corporation"));
		assert!(text(&payload["blocks"][2]["text"]["text"]).contains("Strong evidence:* no"));
		let actions = &payload["blocks"][3]["elements"];
		assert_eq!(
			actions[0]["url"],
			"https://reloop.sh/console/emails?emailId=eml_123"
		);
		assert_eq!(
			actions[1]["url"],
			"https://reloop.sh/console/organizations/org_scam"
		);
		assert_eq!(
			payload["blocks"][1]["fields"][4]["text"],
			"*Severity:*\nhigh / blocked"
		);
	}

	#[test]
	fn abuse_payload_announces_auto_restrictions() {
		let payload = abuse_payload(
			&AbuseAlert {
				organization_id: "org_scam".into(),
				email_log_id: None,
				from_email: "security@paypa1-alerts.test".into(),
				subject: "Verify your account".into(),
				recipient_count: 40,
				severity: AbuseSeverity::High,
				reasons: vec!["credential_harvest".into()],
				action: AbuseAction::Blocked,
				org_name: None,
				strong_evidence: true,
				evidence: vec!["credential_form".into(), "lookalike_from".into()],
				auto_restricted: Some("Automatic: strong phishing evidence".into()),
			},
			BASE,
		);
		assert!(text(&payload["text"]).contains("Organization auto-restricted for phishing"));
		let lines = text(&payload["blocks"][2]["text"]["text"]);
		assert!(lines.contains("Strong evidence:* yes"));
		assert!(lines.contains("credential_form, lookalike_from"));
		assert!(lines.contains("Auto-restricted: Automatic: strong phishing evidence"));
	}

	#[test]
	fn uri_components_are_encoded_like_javascript() {
		assert_eq!(encode("a b&c/d?e=f"), "a%20b%26c%2Fd%3Fe%3Df");
		assert_eq!(encode("-_.!~*'()"), "-_.!~*'()");
	}

	fn slack(url: &str) -> Slack {
		Slack {
			http: reqwest::Client::new(),
			webhook_url: url.into(),
			support_webhook_url: url.into(),
			alerts_webhook_url: url.into(),
			console_base_url: BASE.into(),
		}
	}

	#[tokio::test]
	async fn unconfigured_webhooks_return_false() {
		let slack = slack("");
		assert!(!slack.send_support(&support("Test User", "Hello")).await);
		assert!(
			!slack
				.send_signin(&SigninAlert {
					email: "test@example.com".into(),
					full_name: "Test User".into(),
					..Default::default()
				})
				.await
		);
		assert!(
			!slack
				.send_domain_added(&DomainAddedAlert {
					domain: "example.com".into(),
					domain_id: "domain_test".into(),
					..Default::default()
				})
				.await
		);
	}

	type Received = Arc<Mutex<Vec<Value>>>;

	/// A local webhook answering `status`, recording what it receives.
	async fn webhook(status: StatusCode) -> (String, Received) {
		let received = Received::default();
		let app = Router::new()
			.route(
				"/hook",
				post(
					move |State(received): State<Received>, Json(body): Json<Value>| async move {
						received.lock().unwrap().push(body);
						status
					},
				),
			)
			.with_state(received.clone());
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let url = format!("http://{}/hook", listener.local_addr().unwrap());
		tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
		(url, received)
	}

	#[tokio::test]
	async fn sends_each_alert_to_its_webhook() {
		let (url, received) = webhook(StatusCode::OK).await;
		let slack = slack(&url);
		assert!(
			slack
				.send_support(&support("Test User", "Hello Slack"))
				.await
		);
		assert!(
			slack
				.send_signin(&SigninAlert {
					email: "jane@example.com".into(),
					full_name: "Jane Doe".into(),
					ip: Some("203.0.113.10".into()),
					..Default::default()
				})
				.await
		);
		assert!(
			slack
				.send_domain_added(&DomainAddedAlert {
					domain: "acme.com".into(),
					domain_id: "domain_test".into(),
					org_name: Some("Acme Corp".into()),
					org_id: Some("org_123".into()),
					..Default::default()
				})
				.await
		);
		let received = received.lock().unwrap();
		assert!(text(&received[0]["text"]).contains("Test User"));
		assert!(text(&received[1]["text"]).contains("Jane Doe"));
		assert!(text(&received[1]["text"]).contains("User signed in"));
		assert!(text(&received[2]["text"]).contains("acme.com"));
		assert!(text(&received[2]["text"]).contains("Domain added"));
	}

	#[tokio::test]
	async fn a_failing_webhook_returns_false() {
		let (url, _) = webhook(StatusCode::INTERNAL_SERVER_ERROR).await;
		assert!(
			!slack(&url)
				.send_support(&support("Test User", "Hello"))
				.await
		);
		// Nothing listening.
		assert!(
			!slack("http://127.0.0.1:9/hook")
				.send_support(&support("Test User", "Hello"))
				.await
		);
	}
}
