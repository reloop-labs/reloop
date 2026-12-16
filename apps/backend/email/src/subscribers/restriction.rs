//! `organization.restricted`, published by `admin` when an organization's
//! sending is paused for phishing or scams (automatically or by a platform
//! admin). Goes to every owner and admin. Everything but the organization
//! id comes from the database, so a forged event can neither change the
//! text nor mail an organization that is not restricted.

use super::Ctx;
use crate::{
	db,
	dedup::claim_once,
	errors::{Outcome, Skip, skip},
	models::{OrganizationRestricted, present},
	render::{Template, contexts::OrganizationRestrictedContext},
	subjects::{ORGANIZATION_RESTRICTED, queues},
	worker::Route,
};

/// One mail per restriction: the key includes when it started.
const DEDUP_TTL: u64 = 7 * 24 * 3600;

/// Shown when a restriction has no message (the admin service always sets
/// one; kept equal to its `DEFAULT_CUSTOMER_MESSAGE`).
pub const DEFAULT_MESSAGE: &str = "We paused sending on your account because recent emails looked like phishing or scam messages. If this is a mistake, message our team here and we'll review it quickly.";

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::new(
		ORGANIZATION_RESTRICTED,
		queues::RESTRICTION,
		crate::config::REPUTATION_HANDLER_TIMEOUT,
		ctx.clone(),
		organization_restricted,
	)]
}

/// `Your <app> account is restricted`.
pub fn subject(app_name: &str) -> String {
	format!("Your {app_name} account is restricted")
}

/// The restriction's own message, else the default.
pub fn message(stored: Option<&str>) -> String {
	stored
		.map(str::trim)
		.filter(|m| !m.is_empty())
		.unwrap_or(DEFAULT_MESSAGE)
		.to_string()
}

async fn organization_restricted(
	ctx: Ctx,
	payload: OrganizationRestricted,
) -> anyhow::Result<Outcome> {
	let Some(organization_id) = present(&payload.organization_id) else {
		return skip(Skip::InvalidPayload("organizationId"));
	};
	let Some(restriction) = db::organization_restriction(&ctx.db, organization_id).await? else {
		return skip(Skip::NotFound("restriction"));
	};
	let key = format!(
		"email:organization-restricted:{organization_id}:{}",
		restriction.restricted_at.timestamp_millis()
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let recipients = db::owners_and_admins(&ctx.db, organization_id).await?;
	if recipients.is_empty() {
		return skip(Skip::NoRecipients);
	}

	let message = message(restriction.restriction_message.as_deref());
	let support_url = ctx.url("/dashboard/restricted");
	let subject = subject(&ctx.app_name);
	let mut sent = 0;
	for recipient in &recipients {
		let context = OrganizationRestrictedContext {
			full_name: Some(recipient.name.clone()).filter(|n| !n.is_empty()),
			organization_name: restriction.name.clone(),
			message: message.clone(),
			support_url: support_url.clone(),
			base_url: ctx.config.base_url.clone(),
		};
		// One failed recipient does not stop the others; the claim is kept,
		// as for reputation notices.
		match ctx
			.deliver(
				Template::OrganizationRestricted,
				&context,
				"support",
				&ctx.app_name,
				&recipient.email,
				subject.clone(),
			)
			.await
		{
			Ok(()) => sent += 1,
			Err(error) => tracing::error!(
				error = format!("{error:#}"),
				organization_id,
				"Failed to send organization restricted email"
			),
		}
	}
	Ok(Outcome::Sent(sent))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::subscribers::tests::{FakeMailer, context};

	#[test]
	fn subject_names_the_app() {
		assert_eq!(subject("Reloop"), "Your Reloop account is restricted");
	}

	#[test]
	fn falls_back_to_the_default_message() {
		assert_eq!(message(Some(" Paused. ")), "Paused.");
		assert_eq!(message(Some("  ")), DEFAULT_MESSAGE);
		assert_eq!(message(None), DEFAULT_MESSAGE);
	}

	#[tokio::test]
	async fn payloads_without_an_organization_are_skipped() {
		let mailer = Arc::new(FakeMailer::default());
		let outcome = organization_restricted(
			context(mailer.clone()),
			OrganizationRestricted {
				organization_id: Some("  ".into()),
			},
		)
		.await
		.unwrap();
		assert_eq!(
			outcome,
			Outcome::Skipped(Skip::InvalidPayload("organizationId"))
		);
		assert!(mailer.sent.lock().unwrap().is_empty());
	}

	#[test]
	fn renders_the_message_escaped() {
		let rendered = crate::render::render_with_app_name(
			Template::OrganizationRestricted,
			&OrganizationRestrictedContext {
				full_name: Some("Dana Scully".into()),
				organization_name: "Acme".into(),
				message: "<b>Paused</b>".into(),
				support_url: "https://reloop.test/dashboard/restricted".into(),
				base_url: "https://reloop.test".into(),
			},
			"Reloop",
		)
		.unwrap();
		assert!(rendered.html.contains("&lt;b&gt;Paused&lt;/b&gt;"));
		assert!(
			rendered
				.html
				.contains("https://reloop.test/dashboard/restricted")
		);
		assert!(rendered.text.contains("Dana"));
	}
}
