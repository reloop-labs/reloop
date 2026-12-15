//! Step 4 (`createEmailLog_step4`): the `pending` `email_log` row
//! (`msg_<ms>_<random>` message id, parsed from name/address, recipients,
//! attachments metadata, `provider`, `source` from tags, size), with the
//! same-key race handling (`IdempotentReplay`, freeing a failed winner's
//! key).

use std::sync::LazyLock;

use regex::Regex;
use reloop_send::send_source::{EmailLogTag, source_from_tags};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
	db::{self, NewEmailLog},
	email_log_attachments::serialize_send_attachments,
	extract_address,
};
use crate::{
	errors,
	errors::{SendError, SendResult},
	js::{js_length, js_trim, slice16},
	models::{OneOrMany, SendEmailBody},
	pipeline,
};

pub struct CreateLogInput<'a> {
	pub organization_id: &'a str,
	pub domain_id: &'a str,
	/// Bring-your-own SMTP relay; KumoMTA routes it from the domain record.
	pub smtp_provider_id: Option<&'a str>,
	pub body: &'a SendEmailBody,
	pub api_key_id: Option<&'a str>,
	pub user_id: Option<&'a str>,
	pub idempotency_key: Option<&'a str>,
}

/// `/^(.+?)\s*<[^>]+>$/` (JS `\s`; `.` stops at line terminators).
static DISPLAY_NAME: LazyLock<Regex> = LazyLock::new(|| {
	Regex::new(&format!(
		r"^([^\n\r\u{{2028}}\u{{2029}}]+?){}*<[^>]+>$",
		reloop_send::template_vars::JS_SPACE
	))
	.unwrap()
});

/// `parseFromEmail`: the bare address (case kept).
fn parse_from_email(from: &str) -> String {
	extract_address(from)
}

/// `parseFromName`: the display name of `Name <email>` (incl. nested
/// wrappers), else the address's local part.
fn parse_from_name(from: &str) -> String {
	if let Some(name) = DISPLAY_NAME.captures(from).and_then(|c| c.get(1)) {
		let name = js_trim(name.as_str());
		// `.replace(/^["']|["']$/g, "")`.
		let name = name.strip_prefix(['"', '\'']).unwrap_or(name);
		let name = name.strip_suffix(['"', '\'']).unwrap_or(name);
		if !name.is_empty() && !name.contains('<') && !name.contains('@') {
			return name.to_string();
		}
	}
	let bare = parse_from_email(from);
	bare.split('@').next().unwrap_or(from).to_string()
}

/// `resolveLogUserId`: internal cron/flush uses a synthetic "system"
/// principal for auth headers; `email_log.user_id` references `user`, so
/// that placeholder is never stored.
fn resolve_log_user_id(user_id: Option<&str>) -> Option<&str> {
	user_id.filter(|id| !id.is_empty() && *id != "system")
}

/// `Math.random().toString(36).slice(2)`: the base-36 digits of a random
/// fraction (usually 10 to 12 of them).
fn random_base36() -> String {
	const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
	let mut fraction: f64 = rand::random();
	let mut out = String::new();
	// The shortest base-36 form of a double has at most ~12 significant
	// digits for Math.random()'s 52-bit values.
	while fraction > 0.0 && out.len() < 12 {
		fraction *= 36.0;
		let digit = fraction.floor();
		out.push(DIGITS[digit as usize % 36] as char);
		fraction -= digit;
	}
	if out.is_empty() {
		out.push('0');
	}
	out
}

/// `msg_${Date.now()}_${Math.random().toString(36).slice(2)}`.
fn new_message_id() -> String {
	format!(
		"msg_{}_{}",
		chrono::Utc::now().timestamp_millis(),
		random_base36()
	)
}

/// `Array.isArray(v) ? v : [v]` as JSON.
fn list_json(value: &OneOrMany) -> Value {
	json!(value.to_vec())
}

/// `v ? (Array.isArray(v) ? v : [v]) : undefined`: `""` is falsy.
fn optional_list_json(value: Option<&OneOrMany>) -> Option<Value> {
	match value? {
		OneOrMany::One(v) if v.is_empty() => None,
		other => Some(list_json(other)),
	}
}

/// The TS race branch: `code === "23505" || msg.includes("duplicate key")`
/// on the error drizzle 0.44 throws. drizzle wraps every query error in a
/// `DrizzleQueryError` (no `code`; message `Failed query: <sql>\nparams:
/// <params>`), so the check is true exactly when one of the inserted values
/// contains "duplicate key", whatever the database error was. A real
/// concurrent same-key insert therefore surfaces as a 500 (live in Bun: the
/// loser of a same-key race in a batch is an internal-error item).
fn ts_duplicate_key_branch(row: &NewEmailLog<'_>) -> bool {
	const NEEDLE: &str = "duplicate key";
	let texts = [
		Some(row.message_id),
		row.idempotency_key,
		Some(row.organization_id),
		Some(row.domain_id),
		row.user_id,
		row.apikey_id,
		Some(row.from_email),
		Some(row.from_name),
		row.reply_to,
		Some(row.subject),
		row.text_body,
		row.html_body,
		Some(row.provider),
		Some(row.source),
	];
	let json = [
		Some(&row.to_emails),
		row.cc_emails.as_ref(),
		row.bcc_emails.as_ref(),
		Some(&row.attachments),
		Some(&row.tags),
	];
	texts.into_iter().flatten().any(|t| t.contains(NEEDLE))
		|| json
			.into_iter()
			.flatten()
			.any(|v| v.to_string().contains(NEEDLE))
}

/// `createEmailLog_step4`: the new row's id.
pub async fn create_email_log_step4(db: &PgPool, input: CreateLogInput<'_>) -> SendResult<String> {
	let body = input.body;
	let key = input
		.idempotency_key
		.map(|k| slice16(js_trim(k), 500))
		.filter(|k| !k.is_empty());
	let reply_to = match &body.reply_to {
		Some(OneOrMany::Many(list)) => Some(list.join(", ")),
		Some(OneOrMany::One(value)) => Some(value.clone()),
		None => None,
	};
	let tags: Vec<EmailLogTag> = body
		.tags
		.iter()
		.flatten()
		.map(|t| EmailLogTag {
			name: t.name.clone(),
			value: t.value.clone(),
		})
		.collect();
	let source = source_from_tags(body.tags.as_ref().map(|_| tags.as_slice()));
	let from_email = parse_from_email(&body.from);
	let from_name = parse_from_name(&body.from);
	let size =
		body.text.as_deref().map_or(0, js_length) + body.html.as_deref().map_or(0, js_length);

	let attachments = json!(serialize_send_attachments(body.attachments.as_deref()));
	let provider = match input.smtp_provider_id.filter(|p| !p.is_empty()) {
		Some(provider) => format!("smtp:{provider}"),
		None => "kumomta".to_string(),
	};
	let to_emails = list_json(&body.to);
	let cc_emails = optional_list_json(body.cc.as_ref());
	let bcc_emails = optional_list_json(body.bcc.as_ref());
	let tags = json!(tags);
	let insert_log = || async {
		let id = format!("eml_{}", cuid2::create_id());
		let message_id = new_message_id();
		let row = NewEmailLog {
			id: &id,
			message_id: &message_id,
			idempotency_key: key,
			organization_id: input.organization_id,
			domain_id: input.domain_id,
			user_id: resolve_log_user_id(input.user_id),
			apikey_id: input.api_key_id,
			from_email: &from_email,
			from_name: &from_name,
			to_emails: to_emails.clone(),
			cc_emails: cc_emails.clone(),
			bcc_emails: bcc_emails.clone(),
			reply_to: reply_to.as_deref(),
			subject: &body.subject,
			text_body: body.text.as_deref(),
			html_body: body.html.as_deref(),
			attachments: attachments.clone(),
			provider: &provider,
			source,
			tags: tags.clone(),
			size: size as i64,
		};
		let result = db::insert_email_log(db, &row).await;
		(result, ts_duplicate_key_branch(&row))
	};

	let log_record = match insert_log().await {
		(Ok(record), _) => record,
		// The TS race branch (see `ts_duplicate_key_branch`): hand the
		// same-key winner's id back so the caller refunds its reservation
		// and returns the original; when the winner failed transmission,
		// free its key and insert again as a fresh send.
		(Err(error), true) if key.is_some() => {
			let key = key.unwrap_or_default();
			match pipeline::db::find_by_idempotency_key(db, input.organization_id, key).await? {
				Some(winner) if winner.status == "failed" => {
					pipeline::db::clear_idempotency_key(db, &winner.id).await?;
					insert_log().await.0?
				}
				Some(winner) => return Err(SendError::IdempotentReplay(winner.id)),
				None => return Err(error.into()),
			}
		}
		(Err(error), _) => return Err(error.into()),
	};

	match log_record {
		Some(id) => Ok(id),
		None => Err(errors::database_error("Failed to create email log record").into()),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_from_name_like_ts() {
		assert_eq!(parse_from_name("Acme Team <news@acme.com>"), "Acme Team");
		assert_eq!(parse_from_name("\"Acme\" <news@acme.com>"), "Acme");
		assert_eq!(parse_from_name("news@acme.com"), "news");
		assert_eq!(parse_from_name("a@b.com <news@acme.com>"), "news");
		assert_eq!(parse_from_name("<news@acme.com>"), "news");
		assert_eq!(parse_from_email("Acme <News@Acme.com>"), "News@Acme.com");
	}

	#[test]
	fn system_user_is_never_stored() {
		assert_eq!(resolve_log_user_id(Some("system")), None);
		assert_eq!(resolve_log_user_id(Some("")), None);
		assert_eq!(resolve_log_user_id(Some("u_1")), Some("u_1"));
	}

	#[test]
	fn message_ids_look_like_ts() {
		let id = new_message_id();
		let parts: Vec<&str> = id.split('_').collect();
		assert_eq!(parts[0], "msg");
		assert!(parts[1].parse::<i64>().is_ok());
		assert!(!parts[2].is_empty() && parts[2].len() <= 12);
		assert!(parts[2].chars().all(|c| c.is_ascii_alphanumeric()));
	}

	#[test]
	fn empty_cc_string_is_undefined() {
		assert_eq!(
			optional_list_json(Some(&OneOrMany::One(String::new()))),
			None
		);
		assert_eq!(
			optional_list_json(Some(&OneOrMany::One("a@b.co".into()))),
			Some(json!(["a@b.co"]))
		);
		assert_eq!(
			optional_list_json(Some(&OneOrMany::Many(vec![]))),
			Some(json!([]))
		);
	}

	fn row<'a>(subject: &'a str, tags: Value) -> NewEmailLog<'a> {
		NewEmailLog {
			id: "eml_1",
			message_id: "msg_1_a",
			idempotency_key: Some("k"),
			organization_id: "org_1",
			domain_id: "dom_1",
			user_id: None,
			apikey_id: None,
			from_email: "a@b.co",
			from_name: "a",
			to_emails: json!(["x@y.co"]),
			cc_emails: None,
			bcc_emails: None,
			reply_to: None,
			subject,
			text_body: None,
			html_body: None,
			attachments: json!([]),
			provider: "kumomta",
			source: "transactional",
			tags,
			size: 0,
		}
	}

	/// drizzle's `DrizzleQueryError` has no `code` and its message lists the
	/// params, so the TS race branch runs only when a value says
	/// "duplicate key" (a real unique violation is otherwise a 500).
	#[test]
	fn race_branch_follows_the_drizzle_error_message() {
		assert!(!ts_duplicate_key_branch(&row("Hello", json!([]))));
		assert!(ts_duplicate_key_branch(&row(
			"a duplicate key here",
			json!([])
		)));
		assert!(ts_duplicate_key_branch(&row(
			"Hello",
			json!([{"name": "n", "value": "duplicate key"}])
		)));
		assert!(!ts_duplicate_key_branch(&row("duplicate  key", json!([]))));
	}
}
