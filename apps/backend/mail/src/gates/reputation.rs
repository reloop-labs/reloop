//! `lib/reputation-guard.ts` (`assertReputationAllowed`): sync enforcement
//! of delivery-reputation auto-blocks.
//!
//! Pauses are per sending domain: the async aggregator (logs service) writes
//! an active `org_sending_block` row for the domain whose bounce/complaint
//! rate tripped. This guard runs once the From domain is resolved, before
//! credits are reserved, logs or KumoMTA, and rejects sends from a paused
//! domain with a 403 that tells the sender exactly what rate tripped and how
//! long to wait. The org's other domains keep sending.
//!
//! Fail-open on database errors: reputation must degrade to "allow" rather
//! than taking down all mail (same contract as the rate limiter).

use reloop_send::sender_gate::{DomainSendingBlock, find_domain_sending_block};
use reloop_service::ApiError;
use sqlx::PgPool;

use crate::errors::js_to_fixed;

/// `pausedError`.
fn paused_error(
	domain_name: &str,
	reason: &str,
	bounce_rate: f64,
	complaint_rate: f64,
	retry_after_seconds: i64,
) -> ApiError {
	let pct = |rate: f64| format!("{}%", js_to_fixed(rate * 100.0, 2));
	ApiError::new(403, "Sending temporarily paused")
		.why(format!(
			"Sending is paused for {domain_name} ({reason}: bounce {}, complaint {}). This domain's bounce/complaint rate is above the delivery threshold and further sends would damage its reputation and the shared IPs",
			pct(bounce_rate),
			pct(complaint_rate),
		))
		.fix(format!(
			"Wait {retry_after_seconds}s for the cooldown to expire, clean your recipient list (remove hard-bouncing addresses, only email engaged opt-in contacts), then retry. Your other domains can still send. Contact support if you need an early review"
		))
}

/// The 403 for an active block (`block.domainName ?? domainName`).
fn blocked(block: &DomainSendingBlock, domain_name: &str) -> ApiError {
	paused_error(
		block.domain_name.as_deref().unwrap_or(domain_name),
		&block.reason,
		block.bounce_rate,
		block.complaint_rate,
		block.retry_after_seconds,
	)
}

/// `assertReputationAllowed`: an active (unreleased, unexpired) block for
/// this domain, or a legacy org-wide one, is a 403.
pub async fn assert_reputation_allowed(
	db: &PgPool,
	organization_id: &str,
	domain_id: &str,
	domain_name: &str,
) -> Result<(), ApiError> {
	match find_domain_sending_block(db, organization_id, domain_id).await {
		Ok(Some(block)) => Err(blocked(&block, domain_name)),
		Ok(None) => Ok(()),
		Err(_) => {
			tracing::warn!(
				organization_id,
				domain_id,
				"Reputation DB check failed — failing open"
			);
			Ok(())
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn paused_error_matches_the_ts_wording() {
		let block = DomainSendingBlock {
			domain_name: None,
			reason: "bounce_rate".into(),
			bounce_rate: 0.0812,
			complaint_rate: 0.001,
			retry_after_seconds: 3600,
		};
		let error = blocked(&block, "acme.com");
		assert_eq!(error.status.as_u16(), 403);
		assert_eq!(error.body.message, "Sending temporarily paused");
		assert_eq!(
			error.body.why.as_deref(),
			Some(
				"Sending is paused for acme.com (bounce_rate: bounce 8.12%, complaint 0.10%). This domain's bounce/complaint rate is above the delivery threshold and further sends would damage its reputation and the shared IPs"
			)
		);
		assert_eq!(
			error.body.fix.as_deref(),
			Some(
				"Wait 3600s for the cooldown to expire, clean your recipient list (remove hard-bouncing addresses, only email engaged opt-in contacts), then retry. Your other domains can still send. Contact support if you need an early review"
			)
		);

		let named = DomainSendingBlock {
			domain_name: Some("news.acme.com".into()),
			..block
		};
		assert!(
			blocked(&named, "acme.com")
				.body
				.why
				.unwrap()
				.starts_with("Sending is paused for news.acme.com (")
		);
	}
}
