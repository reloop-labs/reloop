//! Step 3 (`checkDnsHealth_step3` = `ensureSendingDomainVerified`): the live
//! DNS check of every record the domain must publish. Stored verification
//! can be stale if the customer removed records at their DNS host after the
//! last background check. The pipeline maps the result to
//! `errors::{domain_not_found, domain_blocked, domain_suspended,
//! sending_disabled, dns_lookup_failed, dns_health_error}`.

use reloop_send::ensure_sending_domain_verified::{
	SendingDomainDnsResult, ensure_sending_domain_verified, shared_verifier,
};

use crate::state::AppState;

/// `checkDnsHealth_step3`. An error propagates (500), as in TS.
pub async fn check_dns_health_step3(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
) -> anyhow::Result<SendingDomainDnsResult> {
	ensure_sending_domain_verified(
		&state.db,
		shared_verifier(state.config.is_production()),
		domain_id,
		organization_id,
	)
	.await
}
