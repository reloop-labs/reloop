//! The inbox's view of the Dovecot mail store (`lib/mailstore/*`). Dovecot
//! holds the mail; these modules index it, group it into conversations, parse
//! it and map it to the API's shapes.
//!
//! | Module | TS | Owner |
//! | --- | --- | --- |
//! | `mod.rs` (this file) | `doveadm.ts` | scaffold |
//! | [`access`] | `access.ts` | scaffold |
//! | [`ids`] | `ids.ts` (re-export of `reloop_mailstore::ids`) | scaffold |
//! | [`message_index`] | `message-index.ts` | mailstore group |
//! | [`content`] | `content.ts` | mailstore group |
//! | [`mime`] | mailparser `simpleParser` | mailstore group |
//! | [`threads`] | `threads.ts` | mailstore group |
//! | [`serialize`] | `serialize.ts` | mailstore group |
//! | [`service`] | `service.ts` | mailstore group |
//! | [`events`] | `events.ts` | mailstore group |
//!
//! Every read or write starts in [`access`]: the mailbox named by an id must
//! belong to the caller's organization (and the API key's scope) before its
//! address is handed to Dovecot.

pub mod access;
pub mod content;
pub mod events;
pub mod message_index;
pub mod mime;
pub mod serialize;
pub mod service;
pub mod threads;

/// Shared with the mail service (`thread_id` on sends).
pub mod ids {
	pub use reloop_mailstore::ids::*;
}

use reloop_mailstore::{
	DoveadmClient, DoveadmConfig, Row,
	doveadm::{DoveadmError, ImapOptions},
};
use reloop_service::ApiResult;
use serde_json::Value;

use crate::{
	config::{Config, DOVEADM_TIMEOUT},
	errors,
};

/// `row[name]` of a doveadm result row.
#[allow(unused_imports)]
pub use reloop_mailstore::doveadm::field;

/// The connection to Dovecot plus the in-process caches the TS module-level
/// `Map`s held (message index, parsed headers, parsed content). One per
/// process, in `AppState::mailstore`.
pub struct Mailstore {
	client: DoveadmClient,
	/// `message-index.ts`: `indexes`, `inflight`, `headerCache`.
	pub index: message_index::IndexCache,
	/// `content.ts`: `cache` (parsed content by GUID, no attachment bytes).
	pub content: content::ContentCache,
}

impl Mailstore {
	/// `createDoveadmClient({ url, apiKey, imap: { servername, insecureTls } })`:
	/// local Dovecot has a self-signed certificate, so certificate checks
	/// are off unless `NODE_ENV` is `production`.
	pub fn new(config: &Config, http: reqwest::Client) -> Self {
		let client = DoveadmClient::new(
			DoveadmConfig {
				url: config.doveadm_url.clone(),
				api_key: config.doveadm_api_key.clone(),
				timeout: Some(DOVEADM_TIMEOUT),
				imap: ImapOptions {
					servername: config.mailstore_imap_servername.clone(),
					insecure_tls: !config.is_production(),
					..ImapOptions::default()
				},
			},
			http,
		);
		Self::with_client(client)
	}

	pub fn with_client(client: DoveadmClient) -> Self {
		Self {
			client,
			index: message_index::IndexCache::default(),
			content: content::ContentCache::default(),
		}
	}

	/// `doveadm()`: one command. A Dovecot failure becomes a 503 that does not
	/// leak internals; the detail goes to the log.
	pub async fn doveadm(&self, command: &str, params: Value) -> ApiResult<Vec<Row>> {
		self.client.call(command, params).await.map_err(unavailable)
	}

	/// `mailstore.save`: stores a message over IMAP APPEND. Errors are the
	/// raw [`DoveadmError`] (the TS callers decided how to report them).
	pub async fn save(
		&self,
		user: &str,
		folder: &str,
		source: &str,
		flags: &[String],
	) -> Result<(), DoveadmError> {
		self.client.save(user, folder, source, flags).await
	}
}

fn unavailable(error: DoveadmError) -> reloop_service::ApiError {
	tracing::error!(error = %error, "mailstore");
	errors::mailstore_unavailable("The mail store did not respond")
}

#[cfg(test)]
mod tests {
	use super::*;

	#[tokio::test]
	async fn dovecot_failures_are_a_503_without_details() {
		let mut config = Config::from_env();
		config.doveadm_api_key = String::new();
		let store = Mailstore::new(&config, reqwest::Client::new());
		let error = store
			.doveadm("fetch", serde_json::json!({}))
			.await
			.unwrap_err();
		assert_eq!(error.status.as_u16(), 503);
		assert_eq!(error.body.message, "Mail store unavailable");
		assert_eq!(
			error.body.why.as_deref(),
			Some("The mail store did not respond")
		);
	}
}
