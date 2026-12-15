//! `fileInSentFolder` (`lib/kumomta-client.ts`): saves the sender's copy in
//! their Reloop mailbox's Sent folder (Dovecot, `\Seen`) over
//! `reloop_mailstore` (doveadm + IMAP APPEND). Best effort: the message is
//! already on its way, so a failure is only logged. Nothing is filed when
//! `DOVEADM_API_KEY` is empty (no mail store configured).

use reloop_mailstore::doveadm::{DoveadmClient, DoveadmConfig, ImapOptions};
use sqlx::PgPool;

use super::db;
use crate::config::Config;

/// Held in `AppState::sent_folder`.
pub struct SentFolder {
	mailstore: DoveadmClient,
	/// `mailConfig.DOVEADM_API_KEY` is set.
	configured: bool,
}

impl SentFolder {
	/// `createDoveadmClient({ url: DOVEADM_URL, apiKey: DOVEADM_API_KEY,
	/// imap: { servername: MAILSTORE_IMAP_SERVERNAME, insecureTls: !production } })`.
	pub fn new(config: &Config, http: reqwest::Client) -> Self {
		let mailstore = DoveadmClient::new(
			DoveadmConfig {
				url: config.doveadm_url.clone(),
				api_key: config.doveadm_api_key.clone(),
				timeout: None,
				imap: ImapOptions {
					host: None,
					port: None,
					servername: config.mailstore_imap_servername.clone(),
					// Local Dovecot has a self-signed certificate. Skipped only
					// with an explicit `NODE_ENV=development` (TS: whenever
					// not production, including unset).
					insecure_tls: reloop_service::config::is_explicit_development(),
					timeout: None,
				},
			},
			http,
		);
		Self {
			mailstore,
			configured: !config.doveadm_api_key.is_empty(),
		}
	}

	/// `fileInSentFolder(senderEmail, source, emailLogId)`. Not in the TS:
	/// the mailbox must belong to the sending organization (domains are not
	/// unique across organizations in the database), and nothing is filed
	/// without one.
	pub async fn file(
		&self,
		db: &PgPool,
		organization_id: Option<&str>,
		sender_email: &str,
		source: &str,
		email_log_id: &str,
	) {
		// No mail store configured (yet): nothing to file into.
		if !self.configured {
			return;
		}
		let Some(organization_id) = organization_id.filter(|o| !o.is_empty()) else {
			return;
		};
		let result = async {
			let Some(mailbox) =
				db::find_mailbox_email(db, &sender_email.to_lowercase(), organization_id).await?
			else {
				return anyhow::Ok(());
			};
			self.mailstore
				.save(&mailbox, "Sent", source, &["\\Seen".to_string()])
				.await?;
			anyhow::Ok(())
		}
		.await;
		if let Err(error) = result {
			tracing::warn!(
				email_log_id,
				error = %format!("{error:#}"),
				"Failed to file sent message in the Sent folder"
			);
		}
	}
}
