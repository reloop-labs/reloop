//! `deriveHealthPresentation` and the single-address health check
//! (`singleEmailHealthCheckController`).

use reloop_service::ApiResult;

use super::models::{
	EmailHealthCheckResponse, HealthAttributes, HealthMailServer, HealthPresentation, HealthReason,
	HealthState, HealthStatus,
};
use crate::routes::tools::temp_email_checker::{
	check_address,
	dns::{CheckDns, detect_smtp_provider},
	js::js_trim,
	models::{CheckResponse, CheckVerdict},
	score::CheckFlag,
};

/// `singleEmailHealthCheckController`: the address check, an implicit-MX
/// A lookup when there is no MX, and a `deliverable` verdict without MX
/// downgraded to `invalid`.
pub async fn health_check<D: CheckDns>(
	dns: &D,
	input: &str,
) -> ApiResult<EmailHealthCheckResponse> {
	let check = check_address(dns, input).await?;
	Ok(with_health(dns, input, check).await)
}

/// The health half of [`health_check`] for an already checked address
/// (also used for batch rows).
pub async fn with_health<D: CheckDns>(
	dns: &D,
	input: &str,
	mut check: CheckResponse,
) -> EmailHealthCheckResponse {
	let implicit = match check.domain.as_deref() {
		Some(domain) if check.mx_records.is_empty() => dns.implicit_mx(domain).await,
		_ => false,
	};
	let health = derive_health_presentation(input, &check, implicit);
	if check.mx_records.is_empty() && check.verdict == CheckVerdict::Deliverable {
		check.verdict = CheckVerdict::Invalid;
	}
	EmailHealthCheckResponse { check, health }
}

/// `deriveHealthPresentation`. Character classes count like the TS regexes
/// without the `u` flag: `[^\x00-\x7F]` counts UTF-16 code units.
pub fn derive_health_presentation(
	email: &str,
	check: &CheckResponse,
	implicit_mx: bool,
) -> HealthPresentation {
	let raw = js_trim(email);
	let at = raw.rfind('@');
	let user = at.map_or(raw, |i| &raw[..i]).to_string();
	let domain = check
		.domain
		.clone()
		.or_else(|| at.map(|i| raw[i + 1..].to_string()));
	let tag = user.find('+').map(|i| user[i + 1..].to_string());

	let numerical_characters = user.chars().filter(char::is_ascii_digit).count() as u32;
	let alphabetical_characters = user.chars().filter(char::is_ascii_alphabetic).count() as u32;
	let unicode_symbols = user.encode_utf16().filter(|unit| *unit > 0x7f).count() as u32;
	let lower_user = user.to_lowercase();
	let no_reply = ["noreply", "no-reply", "donotreply"]
		.iter()
		.any(|prefix| lower_user.starts_with(prefix));

	let mx_records = check.mx_records.clone();
	let has_mx = !mx_records.is_empty();
	let mx_record = if has_mx {
		mx_records.first().cloned()
	} else if implicit_mx {
		// `implicitMx && domain`: an empty domain is falsy.
		domain.clone().filter(|d| !d.is_empty())
	} else {
		None
	};
	let smtp_provider = detect_smtp_provider(&mx_records).map(str::to_string);
	let flagged = |flag: CheckFlag| check.flags.contains(&flag);

	let (state, score, reason, status, summary) =
		if flagged(CheckFlag::InvalidSyntax) || !check.is_valid_syntax {
			(
				HealthState::Undeliverable,
				0,
				HealthReason::InvalidSyntax,
				HealthStatus::Fail,
				"Failed standard RFC email syntax checks.",
			)
		} else if check.verdict == CheckVerdict::Disposable
			|| check.is_disposable
			|| flagged(CheckFlag::DisposableDomain)
		{
			(
				HealthState::Undeliverable,
				0,
				HealthReason::DisposableDomain,
				HealthStatus::Fail,
				"Disposable / temporary throwaway mailbox provider.",
			)
		} else if !has_mx || flagged(CheckFlag::NoMxRecords) {
			(
				HealthState::Undeliverable,
				0,
				HealthReason::NoMxRecords,
				HealthStatus::Fail,
				if implicit_mx {
					"Domain does not accept mail (no dedicated MX records configured)."
				} else {
					"Domain does not accept mail (no active MX records found)."
				},
			)
		} else if check.verdict == CheckVerdict::Risky
			|| check.is_role_address
			|| flagged(CheckFlag::RoleBasedPrefix)
		{
			(
				HealthState::Risky,
				65,
				HealthReason::RoleBased,
				HealthStatus::Warn,
				"Role-based team mailbox (lower engagement rate).",
			)
		} else if flagged(CheckFlag::PublicInboxDetected) {
			(
				HealthState::Risky,
				50,
				HealthReason::LowDeliverability,
				HealthStatus::Warn,
				"Public mailbox provider with elevated bounce risk.",
			)
		} else {
			(
				HealthState::Deliverable,
				100,
				HealthReason::AcceptedEmail,
				HealthStatus::Pass,
				"Address is deliverable with active MX mail records.",
			)
		};

	HealthPresentation {
		status,
		summary: summary.to_string(),
		state,
		score,
		reason,
		attributes: HealthAttributes {
			free: check.is_free_provider,
			role: check.is_role_address || flagged(CheckFlag::RoleBasedPrefix),
			disposable: check.is_disposable || flagged(CheckFlag::DisposableDomain),
			accept_all: false,
			tag: tag.is_some(),
			numerical_characters,
			alphabetical_characters,
			unicode_symbols,
			mailbox_full: false,
			no_reply,
			secure_email_gateway: smtp_provider.is_some(),
		},
		mail_server: HealthMailServer {
			smtp_provider,
			mx_record,
			mx_records,
			implicit_mx_record: implicit_mx,
			has_mx,
		},
		user,
		domain,
		tag,
	}
}
