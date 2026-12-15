//! The pure half of `ai.controllers.ts`: prompts, the heuristic fallbacks
//! and subject clean-up. JavaScript string semantics are kept: lengths and
//! `slice` count UTF-16 code units, `trim` / `\s` use JavaScript's
//! whitespace, and the case-insensitive regexes match ASCII letters only
//! (non-`u` regexes never fold non-ASCII letters onto ASCII).

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::scope::js_trim;

use crate::js::{len16, slice16_lossy};

/// Cap how many messages enter the reply prompt (most recent first after sort).
pub const REPLY_MAX_MESSAGES: usize = 12;
/// Cap each message body excerpt in the prompt.
pub const REPLY_MAX_BODY_CHARS: usize = 1500;

/// JavaScript's `\s` (WhiteSpace and LineTerminator), as a class body.
const JS_WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// A regex source matching `word` with ASCII-only case folding (`/i`).
fn ascii_ci(word: &str) -> String {
	word.chars()
		.map(|c| {
			if c.is_ascii_alphabetic() {
				format!("[{}{}]", c.to_ascii_uppercase(), c.to_ascii_lowercase())
			} else {
				regex::escape(&c.to_string())
			}
		})
		.collect()
}

static PARAGRAPH_BREAK: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!(r"\n[{JS_WS}]*\n")).unwrap());
static WHITESPACE_RUN: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!("[{JS_WS}]+")).unwrap());
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
/// `/(?:\*\*Subject:\*\*|Subject:)\s*([^\r\n]+)/i`.
static SUBJECT_LABEL: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"(?:{}|{})[{JS_WS}]*([^\r\n]+)",
		ascii_ci("**Subject:**"),
		ascii_ci("Subject:")
	))
	.unwrap()
});
/// `/^Subject:\s*/i`.
static SUBJECT_PREFIX: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(&format!(r"^{}[{JS_WS}]*", ascii_ci("Subject:"))).unwrap());
/// `/^["'`*]+|["'`*]+$/g`.
static WRAPPING_QUOTES: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r#"^["'`*]+|["'`*]+$"#).unwrap());

const GREETINGS: &[&str] = &[
	"hi",
	"hello",
	"hey",
	"dear",
	"greetings",
	"good morning",
	"good afternoon",
	"good evening",
];
const SIGNOFFS: &[&str] = &[
	"best",
	"thanks",
	"thank you",
	"regards",
	"cheers",
	"sincerely",
	"warmly",
];

/// `text.split(/\r?\n/)`.
pub fn split_lines(text: &str) -> Vec<&str> {
	let mut parts: Vec<&str> = text.split('\n').collect();
	let last = parts.len() - 1;
	for part in &mut parts[..last] {
		*part = part.strip_suffix('\r').unwrap_or(part);
	}
	parts
}

/// `/^(word|...)\b[^\n]*/i`: the line starts with one of the words, followed
/// by a non-word character or the end.
fn starts_with_word(line: &str, words: &[&str]) -> bool {
	let bytes = line.as_bytes();
	words.iter().any(|word| {
		bytes.len() >= word.len()
			&& bytes[..word.len()].eq_ignore_ascii_case(word.as_bytes())
			&& bytes
				.get(word.len())
				.is_none_or(|&b| !(b.is_ascii_alphanumeric() || b == b'_'))
	})
}

/// `heuristicSubject`.
pub fn heuristic_subject(text: &str) -> String {
	let lines = split_lines(text);
	let first_meaningful = lines
		.iter()
		.map(|line| js_trim(line))
		.find(|line| {
			!line.is_empty()
				&& !starts_with_word(line, GREETINGS)
				&& !starts_with_word(line, SIGNOFFS)
		})
		.or_else(|| lines.iter().copied().find(|l| !js_trim(l).is_empty()))
		.unwrap_or("Untitled");
	slice16_lossy(first_meaningful, 80)
}

/// `heuristicComposeText`.
pub fn heuristic_compose_text(prompt: &str, subject: Option<&str>) -> String {
	let source = Some(js_trim(prompt))
		.filter(|s| !s.is_empty())
		.or_else(|| subject.map(js_trim))
		.unwrap_or_default();
	if source.is_empty() {
		return "Hello,\n\nI wanted to reach out regarding this matter. Looking forward to your response.\n\nBest regards.".to_string();
	}
	let paragraphs: Vec<&str> = PARAGRAPH_BREAK
		.split(source)
		.map(js_trim)
		.filter(|p| !p.is_empty())
		.collect();
	if paragraphs.is_empty() {
		source.to_string()
	} else {
		paragraphs.join("\n\n")
	}
}

/// `bodyExcerpt`.
pub fn body_excerpt(text_body: Option<&str>, html_body: Option<&str>, max_chars: usize) -> String {
	let from_text = js_trim(text_body.unwrap_or_default());
	let without_tags = HTML_TAG.replace_all(html_body.unwrap_or_default(), " ");
	let collapsed = WHITESPACE_RUN.replace_all(&without_tags, " ");
	let from_html = js_trim(&collapsed);
	let raw = if from_text.is_empty() {
		from_html
	} else {
		from_text
	};
	if raw.is_empty() {
		return String::new();
	}
	if len16(raw) <= max_chars {
		return raw.to_string();
	}
	format!("{}…", slice16_lossy(raw, max_chars))
}

/// `MailboxIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailboxIdentity {
	pub email: String,
	pub display_name: Option<String>,
}

/// `HydratedThreadMessage`: what the reply prompt reads from a thread
/// message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptMessage {
	pub direction: String,
	/// ISO timestamp; empty counts as missing.
	pub message_at: String,
	pub from_email: Option<String>,
	pub from_name: Option<String>,
	pub to_emails: Vec<String>,
	pub cc_emails: Vec<String>,
	pub reply_to: Option<String>,
	pub text_body: Option<String>,
	pub html_body: Option<String>,
}

/// `ComposeFromIdentity`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FromIdentity {
	pub email: Option<String>,
	pub name: Option<String>,
}

/// `formatPerson`.
pub fn format_person(name: Option<&str>, email: Option<&str>) -> String {
	let n = name.map(js_trim).filter(|n| !n.is_empty());
	let e = email.map(js_trim).filter(|e| !e.is_empty());
	match (n, e) {
		(Some(n), Some(e)) => format!("{n} <{e}>"),
		(Some(n), None) => n.to_string(),
		(None, Some(e)) => e.to_string(),
		(None, None) => "(unknown)".to_string(),
	}
}

/// `formatAddressList`: `None` for no addresses; empty entries are skipped.
pub fn format_address_list(emails: &[String]) -> Option<String> {
	if emails.is_empty() {
		return None;
	}
	Some(
		emails
			.iter()
			.filter(|e| !e.is_empty())
			.map(String::as_str)
			.collect::<Vec<_>>()
			.join(", "),
	)
}

fn time_ms(at: &str) -> i64 {
	if at.is_empty() {
		return 0;
	}
	chrono::DateTime::parse_from_rfc3339(at).map_or(0, |t| t.timestamp_millis())
}

/// `new Date(at).toISOString()`.
fn to_iso(at: &str) -> String {
	chrono::DateTime::parse_from_rfc3339(at).map_or_else(
		|_| at.to_string(),
		|t| crate::models::iso(&t.with_timezone(&chrono::Utc)),
	)
}

/// `compactThreadForPrompt`.
pub fn compact_thread_for_prompt(
	subject: Option<&str>,
	participants: &[String],
	mailbox: Option<&MailboxIdentity>,
	messages: &[PromptMessage],
) -> String {
	let mut chronological: Vec<&PromptMessage> = messages.iter().collect();
	// Stable, like `Array.prototype.sort`.
	chronological.sort_by_key(|m| time_ms(&m.message_at));
	let windowed = &chronological[chronological.len().saturating_sub(REPLY_MAX_MESSAGES)..];

	let writing_as = mailbox.map(|m| format_person(m.display_name.as_deref(), Some(&m.email)));
	let mut lines: Vec<String> = Vec::new();
	if let Some(writing_as) = &writing_as {
		lines.push(format!("Writing as: {writing_as}"));
	}
	if let Some(mailbox) = mailbox.filter(|m| !m.email.is_empty()) {
		lines.push(format!("Our mailbox email: {}", mailbox.email));
	}
	if let Some(name) = mailbox
		.and_then(|m| m.display_name.as_deref())
		.filter(|n| !n.is_empty())
	{
		lines.push(format!("Our display name: {name}"));
	}
	let subject = subject.map(js_trim).filter(|s| !s.is_empty());
	lines.push(format!("Subject: {}", subject.unwrap_or("(no subject)")));
	if !participants.is_empty() {
		lines.push(format!("Thread participants: {}", participants.join(", ")));
	}
	lines.push(String::new());
	lines.push("Conversation (oldest → newest):".to_string());

	for msg in windowed {
		let from = format_person(msg.from_name.as_deref(), msg.from_email.as_deref());
		let to = format_address_list(&msg.to_emails).filter(|t| !t.is_empty());
		let cc = format_address_list(&msg.cc_emails).filter(|c| !c.is_empty());
		let when = if msg.message_at.is_empty() {
			"unknown time".to_string()
		} else {
			to_iso(&msg.message_at)
		};
		let body = body_excerpt(
			msg.text_body.as_deref(),
			msg.html_body.as_deref(),
			REPLY_MAX_BODY_CHARS,
		);
		let body = if body.is_empty() {
			"(empty)".to_string()
		} else {
			body
		};
		lines.push("---".to_string());
		lines.push(format!("[{}] at {when}", msg.direction));
		lines.push(format!("From: {from}"));
		if let Some(to) = to {
			lines.push(format!("To: {to}"));
		}
		if let Some(cc) = cc {
			lines.push(format!("Cc: {cc}"));
		}
		if let Some(reply_to) = msg.reply_to.as_deref().filter(|r| !r.is_empty()) {
			lines.push(format!("Reply-To: {reply_to}"));
		}
		lines.push(String::new());
		lines.push(body);
		lines.push(String::new());
	}

	js_trim(&lines.join("\n")).to_string()
}

/// `heuristicReplyText`.
pub fn heuristic_reply_text(thread_context: &str) -> String {
	let last_inbound = thread_context
		.split("---")
		.filter(|block| block.contains("[inbound]"))
		.last();
	let snippet = last_inbound.map(|block| {
		let rest = block.split('\n').skip(2).collect::<Vec<_>>().join(" ");
		slice16_lossy(js_trim(&WHITESPACE_RUN.replace_all(&rest, " ")), 120)
	});
	match snippet.filter(|s| !s.is_empty()) {
		Some(snippet) => {
			let ellipsis = if len16(&snippet) >= 120 { "…" } else { "" };
			format!(
				"Thanks for your message. Regarding: \"{snippet}{ellipsis}\" — I'll follow up shortly."
			)
		}
		None => "Thanks for your message. I'll follow up shortly.".to_string(),
	}
}

/// `cleanGeneratedSubject`.
pub fn clean_generated_subject(raw: &str) -> String {
	let mut text = js_trim(raw).to_string();
	let labelled = SUBJECT_LABEL
		.captures(&text)
		.and_then(|c| c.get(1))
		.map(|m| m.as_str().to_string())
		.filter(|s| !s.is_empty());
	if let Some(labelled) = labelled {
		text = labelled;
	} else if let Some(first_line) = split_lines(&text)
		.into_iter()
		.map(js_trim)
		.find(|l| !l.is_empty())
	{
		text = first_line.to_string();
	}
	let text = WRAPPING_QUOTES.replace_all(&text, "");
	let text = SUBJECT_PREFIX.replace(&text, "");
	let text = WRAPPING_QUOTES.replace_all(&text, "");
	slice16_lossy(js_trim(&text), 100)
}

/// The prompt `generateSubjectController` sends.
pub fn subject_prompt(text: &str) -> String {
	format!(
		"You are crafting an email subject line for an email with the following body content.
Generate a concise, professional, and relevant subject line (maximum 60 characters).
Do NOT use generic greetings like \"Hi\", \"Hello\", \"Inquiry\", or raw conversation quotes.
Extract the key topic or purpose of the email.
Return ONLY the subject text without quotes, punctuation at the end, or \"Subject:\" prefix.

Email Body:
{text}"
	)
}

/// The compose inputs `buildComposeSystemPrompt` reads.
#[derive(Debug, Clone, Default)]
pub struct ComposeInput<'a> {
	pub prompt: Option<&'a str>,
	pub subject: Option<&'a str>,
	pub to: Option<&'a [String]>,
	pub cc: Option<&'a [String]>,
	pub bcc: Option<&'a [String]>,
	pub tone: Option<&'a str>,
	pub from: Option<&'a FromIdentity>,
}

/// `buildComposeSystemPrompt`: `(fullPrompt, hasContext)`.
pub fn build_compose_prompt(input: &ComposeInput<'_>) -> (String, bool) {
	let tone = input.tone.map(js_trim).filter(|t| !t.is_empty());
	let from_email = input.from.and_then(|f| f.email.as_deref());
	let from_name = input.from.and_then(|f| f.name.as_deref());
	let writing_as = (from_email.is_some_and(|e| !e.is_empty())
		|| from_name.is_some_and(|n| !n.is_empty()))
	.then(|| format_person(from_name, from_email));

	let list = |label: &str, values: Option<&[String]>| {
		values
			.filter(|v| !v.is_empty())
			.map(|v| format!("{label}: {}", v.join(", ")))
	};
	let context_parts: Vec<String> = [
		writing_as.as_ref().map(|w| format!("Writing as: {w}")),
		list("To", input.to),
		list("Cc", input.cc),
		list("Bcc", input.bcc),
		input
			.subject
			.map(js_trim)
			.filter(|s| !s.is_empty())
			.map(|s| format!("Subject: {s}")),
	]
	.into_iter()
	.flatten()
	.collect();

	let instruction = input.prompt.map(js_trim).filter(|i| !i.is_empty());
	if instruction.is_none() && context_parts.is_empty() {
		return (String::new(), false);
	}

	let lines: Vec<String> = [
		Some("Compose a new email for the mailbox owner.".to_string()),
		writing_as.as_ref().map(|w| {
			format!(
				"Write in the first person as {w}. Use their name when signing if a sign-off is appropriate."
			)
		}),
		(!context_parts.is_empty()).then(|| {
			"Use the context below to determine the recipients, topic, and content.".to_string()
		}),
		Some(match instruction {
			Some(instruction) => format!("The sender described what they want: {instruction}"),
			None => "No explicit instruction was given — infer the intent from the subject and recipients and write an appropriate outreach email.".to_string(),
		}),
		Some("Do not invent facts, commitments, dates, or links that were not provided.".to_string()),
		Some(
			"Return plain text only (no markdown fences, no subject line, no commentary).".to_string(),
		),
		Some("Use short paragraphs.".to_string()),
		tone.map(|t| format!("Tone: {t}.")),
	]
	.into_iter()
	.flatten()
	.collect();

	let context = context_parts.join("\n");
	let context = if context.is_empty() {
		"(no additional context)".to_string()
	} else {
		context
	};
	(format!("{}\n\n{context}", lines.join("\n")), true)
}

/// `buildReplySystemPrompt`.
pub fn build_reply_system_prompt(
	tone: Option<&str>,
	instruction: Option<&str>,
	mailbox: Option<&MailboxIdentity>,
) -> String {
	let tone = tone.map(js_trim).filter(|t| !t.is_empty());
	let instruction = instruction.map(js_trim).filter(|i| !i.is_empty());
	let writing_as = mailbox.map(|m| format_person(m.display_name.as_deref(), Some(&m.email)));
	[
		Some("You are drafting an email reply for the mailbox owner.".to_string()),
		writing_as.map(|w| {
			format!(
				"Write in the first person as {w}. Use their name when signing if a sign-off is appropriate."
			)
		}),
		Some("Use the conversation history below. Respond to the latest message.".to_string()),
		Some("Address people by the names shown in From headers when available.".to_string()),
		Some("Match the tone of prior outbound messages from us when present.".to_string()),
		Some(
			"Do not invent facts, commitments, dates, or links that are not in the thread."
				.to_string(),
		),
		Some(
			"Return plain text only (no markdown fences, no subject line, no commentary)."
				.to_string(),
		),
		Some("Use short paragraphs.".to_string()),
		tone.map(|t| format!("Tone: {t}.")),
		instruction.map(|i| format!("Additional instruction: {i}")),
	]
	.into_iter()
	.flatten()
	.collect::<Vec<_>>()
	.join(" ")
}

/// `text.match(/[\s\S]{1,5}/g) ?? [text]`: chunks of five UTF-16 code
/// units. `TextEncoder` wrote a surrogate split across chunks as U+FFFD,
/// and so does this.
pub fn fallback_chunks(text: &str) -> Vec<String> {
	if text.is_empty() {
		return vec![String::new()];
	}
	let units: Vec<u16> = text.encode_utf16().collect();
	units.chunks(5).map(String::from_utf16_lossy).collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn heuristic_subject_skips_greetings_and_signoffs() {
		assert_eq!(
			heuristic_subject("Hi Sam,\n\n  Quarterly report is ready  \nThanks"),
			"Quarterly report is ready"
		);
		// `\b`: "Hiring" is not the greeting "Hi".
		assert_eq!(heuristic_subject("Hiring update"), "Hiring update");
		assert_eq!(heuristic_subject("GOOD MORNING team\r\nBudget"), "Budget");
		// Only greetings: the first non-blank line, untrimmed.
		assert_eq!(heuristic_subject("\n  Hello there\nBest"), "  Hello there");
		assert_eq!(heuristic_subject("   "), "Untitled");
		assert_eq!(len16(&heuristic_subject(&"x".repeat(200))), 80);
	}

	#[test]
	fn clean_subject_takes_labels_quotes_and_lengths() {
		assert_eq!(
			clean_generated_subject("Here you go:\n**Subject:** \"Launch plan\"\nBody"),
			"Launch plan"
		);
		assert_eq!(clean_generated_subject("subject: Q3 numbers"), "Q3 numbers");
		assert_eq!(
			clean_generated_subject("\n\n`Renewal reminder`*\nmore"),
			"Renewal reminder"
		);
		assert_eq!(clean_generated_subject("\"\"\""), "");
		assert_eq!(len16(&clean_generated_subject(&"a".repeat(150))), 100);
		// ASCII-only case folding, like a non-`u` JS regex.
		assert_eq!(clean_generated_subject("ſubject: x"), "ſubject: x");
	}

	#[test]
	fn compose_fallback_text() {
		assert_eq!(
			heuristic_compose_text("", Some("  ")),
			"Hello,\n\nI wanted to reach out regarding this matter. Looking forward to your response.\n\nBest regards."
		);
		assert_eq!(
			heuristic_compose_text("First\n \t\nSecond\nline", None),
			"First\n\nSecond\nline"
		);
		assert_eq!(heuristic_compose_text("", Some(" Topic ")), "Topic");
	}

	#[test]
	fn body_excerpts_prefer_text_then_strip_html() {
		assert_eq!(body_excerpt(Some(" hi "), Some("<p>x</p>"), 10), "hi");
		assert_eq!(
			body_excerpt(None, Some("<p>Hello</p>\n<b>you</b>"), 100),
			"Hello you"
		);
		assert_eq!(body_excerpt(Some("abcdef"), None, 3), "abc…");
		assert_eq!(body_excerpt(None, None, 3), "");
	}

	fn message(direction: &str, at: &str, text: &str) -> PromptMessage {
		PromptMessage {
			direction: direction.into(),
			message_at: at.into(),
			from_email: Some("ann@example.com".into()),
			from_name: Some("Ann".into()),
			to_emails: vec!["support@acme.test".into()],
			cc_emails: vec![],
			reply_to: None,
			text_body: Some(text.into()),
			html_body: None,
		}
	}

	#[test]
	fn thread_prompt_is_chronological_and_capped() {
		let mailbox = MailboxIdentity {
			email: "support@acme.test".into(),
			display_name: Some("Acme Support".into()),
		};
		let messages = vec![
			message("outbound", "2026-01-02T00:00:00.000Z", "Second"),
			message("inbound", "2026-01-01T00:00:00.000Z", "First"),
		];
		let prompt = compact_thread_for_prompt(
			Some(" Order "),
			&["ann@example.com".into()],
			Some(&mailbox),
			&messages,
		);
		assert_eq!(
			prompt,
			"Writing as: Acme Support <support@acme.test>\n\
			Our mailbox email: support@acme.test\n\
			Our display name: Acme Support\n\
			Subject: Order\n\
			Thread participants: ann@example.com\n\
			\n\
			Conversation (oldest → newest):\n\
			---\n\
			[inbound] at 2026-01-01T00:00:00.000Z\n\
			From: Ann <ann@example.com>\n\
			To: support@acme.test\n\
			\n\
			First\n\
			\n\
			---\n\
			[outbound] at 2026-01-02T00:00:00.000Z\n\
			From: Ann <ann@example.com>\n\
			To: support@acme.test\n\
			\n\
			Second"
		);
		let many: Vec<PromptMessage> = (0..20)
			.map(|i| {
				message(
					"inbound",
					&format!("2026-01-01T00:00:{i:02}.000Z"),
					&format!("m{i}"),
				)
			})
			.collect();
		let prompt = compact_thread_for_prompt(None, &[], None, &many);
		assert!(prompt.starts_with("Subject: (no subject)\n\nConversation"));
		assert_eq!(prompt.matches("---").count(), REPLY_MAX_MESSAGES);
		assert!(!prompt.contains("\nm7\n") && prompt.contains("\nm8\n"));
	}

	#[test]
	fn reply_fallback_quotes_the_last_inbound_message() {
		let context = compact_thread_for_prompt(
			None,
			&[],
			None,
			&[message(
				"inbound",
				"2026-01-01T00:00:00.000Z",
				"Where is my order?",
			)],
		);
		assert_eq!(
			heuristic_reply_text(&context),
			"Thanks for your message. Regarding: \"From: Ann <ann@example.com> To: support@acme.test Where is my order?\" — I'll follow up shortly."
		);
		assert_eq!(
			heuristic_reply_text("no blocks"),
			"Thanks for your message. I'll follow up shortly."
		);
	}

	#[test]
	fn compose_prompt_lists_the_context() {
		let to = vec!["bob@example.com".to_string()];
		let from = FromIdentity {
			email: Some("ann@acme.test".into()),
			name: Some("Ann".into()),
		};
		let (prompt, has_context) = build_compose_prompt(&ComposeInput {
			prompt: Some(" Ask for the invoice "),
			subject: Some("Invoice"),
			to: Some(&to),
			tone: Some("friendly"),
			from: Some(&from),
			..Default::default()
		});
		assert!(has_context);
		assert_eq!(
			prompt,
			"Compose a new email for the mailbox owner.\n\
			Write in the first person as Ann <ann@acme.test>. Use their name when signing if a sign-off is appropriate.\n\
			Use the context below to determine the recipients, topic, and content.\n\
			The sender described what they want: Ask for the invoice\n\
			Do not invent facts, commitments, dates, or links that were not provided.\n\
			Return plain text only (no markdown fences, no subject line, no commentary).\n\
			Use short paragraphs.\n\
			Tone: friendly.\n\
			\n\
			Writing as: Ann <ann@acme.test>\n\
			To: bob@example.com\n\
			Subject: Invoice"
		);
		assert_eq!(
			build_compose_prompt(&ComposeInput::default()),
			(String::new(), false)
		);
	}

	#[test]
	fn reply_system_prompt() {
		assert_eq!(
			build_reply_system_prompt(Some(" "), Some("Be brief"), None),
			"You are drafting an email reply for the mailbox owner. Use the conversation history below. Respond to the latest message. Address people by the names shown in From headers when available. Match the tone of prior outbound messages from us when present. Do not invent facts, commitments, dates, or links that are not in the thread. Return plain text only (no markdown fences, no subject line, no commentary). Use short paragraphs. Additional instruction: Be brief"
		);
	}

	#[test]
	fn fallback_streams_in_five_unit_chunks() {
		assert_eq!(fallback_chunks("Hello world"), ["Hello", " worl", "d"]);
		assert_eq!(fallback_chunks(""), [""]);
		// An emoji split across chunks turns into two U+FFFD, as TextEncoder did.
		assert_eq!(fallback_chunks("abcd😀"), ["abcd\u{FFFD}", "\u{FFFD}"]);
	}

	#[test]
	fn js_string_helpers() {
		assert_eq!(split_lines("a\r\nb\r"), ["a", "b\r"]);
		assert_eq!(format_person(Some(" "), None), "(unknown)");
		assert_eq!(format_address_list(&[]), None);
		assert_eq!(
			format_address_list(&["a".into(), String::new(), "b".into()]).as_deref(),
			Some("a, b")
		);
	}
}
