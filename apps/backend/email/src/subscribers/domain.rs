//! `domain.verified` (from `domain` and `workflow`) and
//! `dns_config.requested` (the dashboard's "forward DNS records").

use super::{Ctx, address};
use crate::{
	db,
	dedup::{allow_dns_config_send, claim_once, release},
	dns_group,
	errors::{Outcome, Skip, skip},
	models::{DnsConfigRequested, DomainVerified, present},
	render::{
		Template,
		contexts::{DnsConfigContext, DomainVerifiedContext},
	},
	subjects::{DNS_CONFIG_REQUESTED, DOMAIN_VERIFIED, queues},
	worker::Route,
};

/// Both `domain` and `workflow` publish `domain.verified`; one mail per
/// domain within this window.
const VERIFIED_DEDUP_TTL: u64 = 10 * 60;
/// Longest domain name (RFC 1035).
const MAX_DOMAIN_LENGTH: usize = 253;

/// Letters, digits, dots, hyphens and underscores (DKIM/DMARC labels),
/// at most 253 characters: the domain goes into the subject and the body.
fn is_domain_name(domain: &str) -> bool {
	domain.len() <= MAX_DOMAIN_LENGTH
		&& domain.contains('.')
		&& domain
			.chars()
			.all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![
		Route::with_default_timeout(
			DOMAIN_VERIFIED,
			queues::DOMAIN,
			ctx.clone(),
			domain_verified,
		),
		Route::with_default_timeout(
			DNS_CONFIG_REQUESTED,
			queues::DOMAIN,
			ctx.clone(),
			dns_config,
		),
	]
}

/// Goes to the organization's current owners and admins. The TypeScript
/// service mailed the domain's creator, even after they had left the
/// organization.
async fn domain_verified(ctx: Ctx, payload: DomainVerified) -> anyhow::Result<Outcome> {
	let (Some(domain_id), Some(organization_id)) = (
		present(&payload.domain_id),
		present(&payload.organization_id),
	) else {
		return skip(Skip::InvalidPayload("domainId / organizationId"));
	};
	let Some(domain) = db::domain_in_organization(&ctx.db, domain_id, organization_id).await?
	else {
		return skip(Skip::NotFound("domain"));
	};
	let recipients = db::owners_and_admins(&ctx.db, organization_id).await?;
	if recipients.is_empty() {
		return skip(Skip::NoRecipients);
	}
	let key = format!("email:domain-verified:{domain_id}");
	if !claim_once(&ctx.cache, &key, VERIFIED_DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let mut sent = 0;
	let mut last_error = None;
	for recipient in &recipients {
		let context = DomainVerifiedContext {
			full_name: Some(
				Some(recipient.name.as_str())
					.filter(|n| !n.is_empty())
					.unwrap_or("User")
					.to_string(),
			),
			domain: domain.domain.clone(),
			dashboard_url: ctx.url("/dashboard/domain"),
			base_url: ctx.config.base_url.clone(),
			is_sending_email_enabled: domain.is_sending_email_enabled,
			is_receiving_email_enabled: domain.is_receiving_email_enabled,
			is_tracking_enabled: domain.is_click_tracking_enabled
				|| domain.is_open_tracking_enabled,
		};
		match ctx
			.deliver(
				Template::DomainVerified,
				&context,
				"support",
				&ctx.app_name,
				&recipient.email,
				format!("Domain {} has been verified", domain.domain),
			)
			.await
		{
			Ok(()) => sent += 1,
			Err(error) => {
				tracing::error!(
					error = format!("{error:#}"),
					organization_id,
					"Failed to send domain verified email"
				);
				last_error = Some(error);
			}
		}
	}
	match last_error {
		// Nobody got it: let a re-publish try again.
		Some(error) if sent == 0 => {
			release(&ctx.cache, &key).await;
			Err(error)
		}
		_ => Ok(Outcome::Sent(sent)),
	}
}

async fn dns_config(ctx: Ctx, payload: DnsConfigRequested) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	let Some(domain) = present(&payload.domain).filter(|d| is_domain_name(d)) else {
		return skip(Skip::InvalidPayload("domain"));
	};
	if !allow_dns_config_send(&ctx.cache, to, domain, present(&payload.organization_id)).await {
		return skip(Skip::Throttled);
	}
	let grouped = dns_group::group(&payload.records);
	let context = DnsConfigContext {
		full_name: Some("User".into()),
		domain: domain.to_string(),
		dkim_records: grouped.dkim_records,
		sending_records: Some(grouped.sending_records),
		dmarc_records: grouped.dmarc_records,
		receiving_records: grouped.receiving_records,
		tracking_records: grouped.tracking_records,
		spf_records: None,
		dashboard_url: ctx.url("/dashboard/domain"),
		base_url: ctx.config.base_url.clone(),
	};
	ctx.deliver(
		Template::DnsConfig,
		&context,
		"support",
		&ctx.app_name,
		to,
		format!("DNS Configuration for {domain}"),
	)
	.await?;
	Ok(Outcome::Sent(1))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn dns_config_domains_must_look_like_domains() {
		assert!(is_domain_name("acme.com"));
		assert!(is_domain_name("mail.bücher.de"));
		for bad in [
			"acme",
			"acme.com\r\nBcc: x",
			"<b>x</b>.com",
			"a b.com",
			&"a.".repeat(200),
		] {
			assert!(!is_domain_name(bad), "{bad}");
		}
	}
}
