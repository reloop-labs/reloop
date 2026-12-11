//! Send one recipient (`lib/campaign/send-recipient.ts`).
//!
//! Order matters: re-check opt-outs, then claim (the atomic pending →
//! sending update decides which worker sends; nobody sends without winning
//! it), then call mail with the recipient's Idempotency-Key, then record the
//! outcome with a transition that only applies to a row still `sending`.

use super::{
	audience::html_to_text,
	claim,
	interpolate::{interpolate, merge_vars},
	mail::{self, MailAuth, MailBody, MailError, Tag, TemplateRef},
	membership::send_time_skip_reason,
	model::{RecipientRow, SendCampaign, load_merge_contact},
	unsubscribe::{
		append_unsubscribe_footer, campaign_list_headers, mailto_unsubscribe_url,
		one_click_unsubscribe_url, resolve_unsubscribe_base, sign_preferences_token,
		tracking_protocol, unsubscribe_page_url,
	},
};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
	Sent,
	Skipped,
	Failed,
	/// Not ours to send (claimed elsewhere, cancelled, already final).
	Ignored,
	/// Mail answered 402: out of credits or over the plan's cap.
	QuotaExceeded,
	/// Mail answered 429, or could not be reached; the row went back to
	/// `pending`.
	RateLimited {
		retry_after_seconds: Option<u64>,
	},
}

/// Per-batch context: the campaign and its unsubscribe base, resolved once
/// per batch instead of once per recipient.
pub struct BatchContext<'a> {
	pub campaign: &'a SendCampaign,
	pub api_key_id: Option<&'a str>,
	unsubscribe_base: tokio::sync::OnceCell<String>,
}

impl<'a> BatchContext<'a> {
	pub fn new(campaign: &'a SendCampaign, api_key_id: Option<&'a str>) -> Self {
		Self {
			campaign,
			api_key_id,
			unsubscribe_base: tokio::sync::OnceCell::new(),
		}
	}

	async fn unsubscribe_base(&self, state: &AppState) -> anyhow::Result<&str> {
		self.unsubscribe_base
			.get_or_try_init(|| async {
				resolve_unsubscribe_base(
					&state.db,
					&self.campaign.organization_id,
					&self.campaign.from_email,
					&state.config.tracking_base_url,
					tracking_protocol(&state.config.base_url),
				)
				.await
				.map_err(anyhow::Error::from)
			})
			.await
			.map(String::as_str)
	}
}

/// `sendCampaignRecipient`. Errors are infrastructure failures (database);
/// the row is then left as it was (`pending`, or `sending` and reclaimed
/// later with the same Idempotency-Key).
pub async fn send_recipient(
	state: &AppState,
	ctx: &BatchContext<'_>,
	recipient: &RecipientRow,
) -> anyhow::Result<Outcome> {
	let campaign = ctx.campaign;
	let db = &state.db;

	if let Some(reason) = send_time_skip_reason(
		db,
		campaign,
		&recipient.email,
		recipient.contact_id.as_deref(),
	)
	.await?
	{
		claim::skip_pending(db, &recipient.id, reason).await?;
		return Ok(Outcome::Skipped);
	}

	// Atomic claim: a concurrent worker or a cancel may have changed the
	// row since we read it. Never send unless this update is the one that won.
	if !claim::claim(db, &recipient.id).await? {
		return Ok(Outcome::Ignored);
	}

	let contact = match recipient.contact_id.as_deref() {
		Some(id) => load_merge_contact(db, id, &campaign.organization_id).await?,
		None => None,
	};

	// Contacts get a signed main-list unsubscribe link (on the sender's
	// tracking domain when it has one); CSV recipients without a contact get
	// a mailto to the sender so the link is never empty.
	let (unsubscribe_url, one_click_url) = match &contact {
		Some(contact) => {
			let token = sign_preferences_token(
				&contact.id,
				&campaign.organization_id,
				&state.config.preferences_secret,
			);
			let base = ctx.unsubscribe_base(state).await?;
			(
				Some(unsubscribe_page_url(&token, base)),
				Some(one_click_unsubscribe_url(&token, base)),
			)
		}
		None => (
			mailto_unsubscribe_url(&campaign.from_email, campaign.reply_to.as_deref()),
			None,
		),
	};

	let vars = merge_vars(
		&recipient.email,
		contact.as_ref().and_then(|c| c.first_name.as_deref()),
		contact.as_ref().and_then(|c| c.last_name.as_deref()),
		unsubscribe_url.as_deref(),
	);
	let subject = interpolate(&campaign.subject, &vars, false);
	let with_footer = match &unsubscribe_url {
		Some(url) => append_unsubscribe_footer(&campaign.content_html, url),
		None => campaign.content_html.clone(),
	};
	let html = interpolate(&with_footer, &vars, true);
	let text = Some(html_to_text(&html))
		.filter(|t| !t.is_empty())
		.unwrap_or_else(|| subject.clone());
	let headers: serde_json::Map<String, serde_json::Value> = campaign_list_headers(
		one_click_url.as_deref(),
		&campaign.from_email,
		campaign.reply_to.as_deref(),
		&campaign.id,
	)
	.into_iter()
	.map(|(k, v)| (k.to_string(), v.into()))
	.collect();
	let template = if campaign.content_html.is_empty() {
		campaign
			.template_id
			.as_deref()
			.map(str::trim)
			.filter(|t| !t.is_empty())
			.map(|id| TemplateRef {
				id: id.to_string(),
				variables: Default::default(),
			})
	} else {
		None
	};

	let body = MailBody {
		from: campaign.sender(),
		to: recipient.email.clone(),
		subject,
		html,
		text,
		tags: vec![Tag {
			name: "campaign",
			value: campaign.id.clone(),
		}],
		reply_to: campaign.reply_to.clone().filter(|r| !r.is_empty()),
		headers: (!headers.is_empty()).then_some(headers),
		template,
	};
	let idempotency_key = claim::idempotency_key(&campaign.id, &recipient.id);
	let auth = MailAuth {
		organization_id: &campaign.organization_id,
		user_id: &campaign.user_id,
		api_key_id: ctx.api_key_id,
		idempotency_key: Some(&idempotency_key),
	};
	let result = mail::send(
		&state.http,
		&state.config.mail_send_url(),
		&state.config.internal_secret,
		&auth,
		&body,
	)
	.await;

	match result {
		Ok(sent) => {
			// Not ours any more (should not happen once claimed): don't double count.
			if !claim::finish_sent(db, &recipient.id, sent.email_log_id.as_deref()).await? {
				return Ok(Outcome::Ignored);
			}
			Ok(Outcome::Sent)
		}
		Err(error) => {
			tracing::warn!(
				recipient_id = recipient.id,
				campaign_id = campaign.id,
				error = %error,
				"campaign recipient send failed"
			);
			match &error {
				// Mail refused before sending: the recipient goes back to the queue.
				MailError::Rejected { status: 402, .. } => {
					claim::release(db, &recipient.id, &error.message()).await?;
					Ok(Outcome::QuotaExceeded)
				}
				MailError::Rejected {
					status: 429,
					retry_after_seconds,
					..
				} => {
					claim::release(db, &recipient.id, &error.message()).await?;
					Ok(Outcome::RateLimited {
						retry_after_seconds: *retry_after_seconds,
					})
				}
				MailError::Unreachable(_) => {
					claim::release(db, &recipient.id, &error.message()).await?;
					Ok(Outcome::RateLimited {
						retry_after_seconds: None,
					})
				}
				// Any other answer, or a timeout after the request went out:
				// final, like TS. Never retried, so never sent twice.
				MailError::Rejected { .. } | MailError::Ambiguous(_) => {
					if !claim::finish_failed(db, &recipient.id, &error.message()).await? {
						return Ok(Outcome::Ignored);
					}
					Ok(Outcome::Failed)
				}
			}
		}
	}
}
