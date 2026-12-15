//! The new-domain daily cap (`checkDomainAgeDailyCap` from
//! `@reloop/db/domain-age-cap`, as `send-email.controllers.ts` calls it):
//! stored registrar date, else live RDAP (written back), else the Reloop
//! creation date; the admin override can only raise the cap. The logic is
//! `reloop_send::domain_age_cap`.

use reloop_send::domain_age_cap::{DomainAgeInput, check_domain_age_daily_cap as check_cap};

use crate::{models::SendingDomain, state::AppState};

/// What the pipeline reads of the TS result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainAgeCheck {
	pub allowed: bool,
	/// `null` = dynamic (no age cap).
	pub cap: Option<i64>,
	pub age_days: i64,
	pub sent_today: i64,
}

/// `checkDomainAgeDailyCap({ domain, recipientCount })`. An error (the
/// sent-today count) propagates (500), as in TS.
pub async fn check_domain_age_daily_cap(
	state: &AppState,
	domain: &SendingDomain,
	recipient_count: i64,
) -> anyhow::Result<DomainAgeCheck> {
	let input = DomainAgeInput {
		id: &domain.id,
		domain: &domain.domain,
		created_at: domain.created_at,
		registered_at: domain.registered_at,
		daily_cap_override: domain.daily_cap_override.map(i64::from),
	};
	let result = check_cap(
		&state.db,
		&input,
		recipient_count,
		reloop_service::billing::now_millis(),
	)
	.await?;
	Ok(DomainAgeCheck {
		allowed: result.allowed,
		cap: result.cap,
		age_days: result.age_days,
		sent_today: result.sent_today,
	})
}
