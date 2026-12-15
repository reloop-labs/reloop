//! Client for the Dovecot mail store's doveadm HTTP API
//! (`@reloop/mailstore/doveadm`). Dovecot is the source of truth for mailbox
//! contents.
//!
//! The API key can act on every mailbox, so callers must check that a mailbox
//! belongs to the caller's organization before passing its address, and only
//! build parameters from trusted values: never forward request input as a
//! parameter name, `allUsers`, `sourceUser` or a raw search query.

use std::{sync::LazyLock, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::imap_append::{ImapAppendConfig, imap_append};

/// One result row. doveadm returns string values; read them with [`field`].
pub type Row = Map<String, Value>;

/// The string value of `name` in a row (`row[name]` in TS).
pub fn field<'r>(row: &'r Row, name: &str) -> Option<&'r str> {
	row.get(name).and_then(Value::as_str)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DoveadmError(pub String);

/// `createDoveadmClient`'s config.
#[derive(Debug, Clone)]
pub struct DoveadmConfig {
	pub url: String,
	pub api_key: String,
	/// Per call; default 15 s.
	pub timeout: Option<Duration>,
	/// Internal IMAP listener for saves. `host` defaults to the doveadm
	/// host and `port` to 1430.
	pub imap: ImapOptions,
}

#[derive(Debug, Clone, Default)]
pub struct ImapOptions {
	pub host: Option<String>,
	pub port: Option<u16>,
	pub servername: String,
	pub insecure_tls: bool,
	pub timeout: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct DoveadmClient {
	http: reqwest::Client,
	endpoint: String,
	authorization: String,
	api_key: String,
	timeout: Duration,
	imap: ImapAppendConfig,
}

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

/// The JS `slice(0, n)` of `s` (in chars, close enough for log text).
fn head(s: &str, n: usize) -> &str {
	match s.char_indices().nth(n) {
		Some((i, _)) => &s[..i],
		None => s,
	}
}

/// `new URL(url).hostname`, without brackets around IPv6.
fn hostname(url: &str) -> String {
	reqwest::Url::parse(url)
		.ok()
		.and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_string()))
		.unwrap_or_default()
}

impl DoveadmClient {
	/// `http` is the client calls go through (e.g. `reloop_service::http`'s);
	/// each call sets its own timeout.
	pub fn new(config: DoveadmConfig, http: reqwest::Client) -> Self {
		let authorization = if config.api_key.is_empty() {
			String::new()
		} else {
			format!(
				"X-Dovecot-API {}",
				STANDARD.encode(config.api_key.as_bytes())
			)
		};
		let endpoint = format!("{}/doveadm/v1", config.url.trim_end_matches('/'));
		let imap = ImapAppendConfig {
			host: config
				.imap
				.host
				.clone()
				.unwrap_or_else(|| hostname(&config.url)),
			port: config.imap.port.unwrap_or(1430),
			servername: config.imap.servername.clone(),
			insecure_tls: config.imap.insecure_tls,
			timeout: config.imap.timeout,
		};
		Self {
			http,
			endpoint,
			authorization,
			api_key: config.api_key,
			timeout: config.timeout.unwrap_or(Duration::from_secs(15)),
			imap,
		}
	}

	/// Runs one command and returns its result rows. A missing user or folder
	/// (exit codes 67/68) is an empty result; anything else is an error.
	/// `params` is a JSON object of string, string-array and boolean values.
	pub async fn call(&self, command: &str, params: Value) -> Result<Vec<Row>, DoveadmError> {
		if self.authorization.is_empty() {
			return Err(DoveadmError("doveadm API key is not set".into()));
		}
		let response = self
			.http
			.post(&self.endpoint)
			.header("Authorization", &self.authorization)
			.header("Content-Type", "application/json")
			.timeout(self.timeout)
			.body(json!([[command, params, "c"]]).to_string())
			.send()
			.await
			.map_err(|e| DoveadmError(format!("doveadm {command} failed: {}", e.without_url())))?;
		let status = response.status();
		if !status.is_success() {
			// Dovecot's reason (e.g. a JSON parse error); never mail content.
			let text = response.text().await.unwrap_or_default();
			let reason = WHITESPACE.replace_all(&text, " ");
			let reason = head(reason.trim(), 200);
			let suffix = if reason.is_empty() {
				String::new()
			} else {
				format!(": {reason}")
			};
			return Err(DoveadmError(format!(
				"doveadm {command} returned HTTP {}{suffix}",
				status.as_u16()
			)));
		}
		let body: Value = response
			.json()
			.await
			.map_err(|e| DoveadmError(format!("doveadm {command} failed: {}", e.without_url())))?;
		parse_reply(command, body)
	}

	/// Stores a message in a folder with `flags` (e.g. `\Seen`) set, over
	/// IMAP APPEND on Dovecot's internal listener: doveadm's HTTP API rejects
	/// messages over 32 KiB.
	pub async fn save(
		&self,
		user: &str,
		folder: &str,
		source: &str,
		flags: &[String],
	) -> Result<(), DoveadmError> {
		if self.api_key.is_empty() {
			return Err(DoveadmError("doveadm API key is not set".into()));
		}
		imap_append(&self.imap, &self.api_key, user, folder, source, flags)
			.await
			.map_err(|e| DoveadmError(format!("save to {folder} failed: {e}")))
	}
}

/// The first reply of a doveadm response: `["doveadmResponse", rows, tag]`
/// or `["error", {type, exitCode}, tag]`.
pub fn parse_reply(command: &str, body: Value) -> Result<Vec<Row>, DoveadmError> {
	let Some(reply) = body.as_array().and_then(|r| r.first()) else {
		return Err(DoveadmError(format!("doveadm {command}: empty response")));
	};
	let kind = reply.get(0).and_then(Value::as_str);
	let data = reply.get(1);
	if kind == Some("error") {
		let exit_code = data.and_then(|d| d.get("exitCode")).and_then(Value::as_i64);
		if matches!(exit_code, Some(67 | 68)) {
			return Ok(Vec::new());
		}
		let kind = data
			.and_then(|d| d.get("type"))
			.and_then(Value::as_str)
			.unwrap_or("error");
		let code = exit_code.map_or_else(|| "?".to_string(), |c| c.to_string());
		return Err(DoveadmError(format!(
			"doveadm {command} failed: {kind} (exit {code})"
		)));
	}
	Ok(match data {
		Some(Value::Array(rows)) => rows.iter().filter_map(|r| r.as_object().cloned()).collect(),
		_ => Vec::new(),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn replies() {
		let rows = parse_reply(
			"fetch",
			json!([["doveadmResponse", [{"guid": "g1", "uid": "1"}], "c"]]),
		)
		.unwrap();
		assert_eq!(rows.len(), 1);
		assert_eq!(field(&rows[0], "guid"), Some("g1"));
		assert_eq!(field(&rows[0], "missing"), None);

		assert_eq!(
			parse_reply(
				"fetch",
				json!([["error", {"type": "exitCode", "exitCode": 68}, "c"]])
			)
			.unwrap(),
			Vec::<Row>::new()
		);
		assert_eq!(
			parse_reply("fetch", json!([["error", {"exitCode": 67}, "c"]])).unwrap(),
			Vec::<Row>::new()
		);
		assert_eq!(
			parse_reply(
				"move",
				json!([["error", {"type": "exitCode", "exitCode": 75}, "c"]])
			)
			.unwrap_err()
			.0,
			"doveadm move failed: exitCode (exit 75)"
		);
		assert_eq!(
			parse_reply("move", json!([["error", {}, "c"]]))
				.unwrap_err()
				.0,
			"doveadm move failed: error (exit ?)"
		);
		assert_eq!(
			parse_reply("move", json!([])).unwrap_err().0,
			"doveadm move: empty response"
		);
		// A non-array result is no rows.
		assert!(
			parse_reply("flagsAdd", json!([["doveadmResponse", {}, "c"]]))
				.unwrap()
				.is_empty()
		);
	}

	#[test]
	fn config_defaults() {
		let client = DoveadmClient::new(
			DoveadmConfig {
				url: "http://dovecot:2480/".into(),
				api_key: "k".into(),
				timeout: None,
				imap: ImapOptions {
					servername: "imap.reloop.sh".into(),
					..Default::default()
				},
			},
			reqwest::Client::new(),
		);
		assert_eq!(client.endpoint, "http://dovecot:2480/doveadm/v1");
		assert_eq!(client.authorization, "X-Dovecot-API aw==");
		assert_eq!(client.imap.host, "dovecot");
		assert_eq!(client.imap.port, 1430);
		assert_eq!(client.timeout, Duration::from_secs(15));
	}

	#[tokio::test]
	async fn without_a_key_nothing_is_called() {
		let client = DoveadmClient::new(
			DoveadmConfig {
				url: "http://127.0.0.1:1".into(),
				api_key: String::new(),
				timeout: None,
				imap: ImapOptions::default(),
			},
			reqwest::Client::new(),
		);
		assert_eq!(
			client.call("fetch", json!({})).await.unwrap_err().0,
			"doveadm API key is not set"
		);
		assert_eq!(
			client.save("u", "Sent", "x", &[]).await.unwrap_err().0,
			"doveadm API key is not set"
		);
	}
}
