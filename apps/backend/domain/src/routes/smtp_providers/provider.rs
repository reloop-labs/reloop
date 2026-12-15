//! A port of `lib/smtp-provider.ts` minus the transport (group
//! `smtp_providers`): `loadRelayDomains`, `presentSmtpProvider`,
//! `findOrgSmtpProvider`, `getSmtpProviderLimit`, `assertSmtpProviderQuota`,
//! `resolveSmtpHost`, `assertSecurityAllowed`. The transport
//! (`testSmtpConnection`, `sendSmtpTestEmail`) is in `smtp.rs`.

use std::collections::HashMap;

use reloop_service::{
	ApiError, ApiResult,
	billing::{is_self_hosted, iso},
	pricing::{PlanId, get_plan_limits},
};
use reloop_webhook_delivery::{
	resolve::{ResolvedTarget, SsrfBlocked, resolve_public_target},
	secret::SecretCodec,
};
use sqlx::{PgConnection, PgExecutor};

use super::{
	db::{self, SmtpProviderRow},
	models::{SmtpProvider, SmtpProviderDomain, SmtpSecurity},
};
use crate::{config::Config, errors::smtp_provider as errors, shared::reserved_domains};

/// Live domains relayed through each provider, keyed by provider id.
pub async fn load_relay_domains<'e>(
	db: impl PgExecutor<'e>,
	provider_ids: &[String],
) -> ApiResult<HashMap<String, Vec<SmtpProviderDomain>>> {
	let mut map: HashMap<String, Vec<SmtpProviderDomain>> = HashMap::new();
	if provider_ids.is_empty() {
		return Ok(map);
	}
	let rows = db::relay_domains(db, provider_ids)
		.await
		.map_err(ApiError::internal)?;
	for (id, domain, provider_id) in rows {
		let Some(provider_id) = provider_id else {
			continue;
		};
		map.entry(provider_id)
			.or_default()
			.push(SmtpProviderDomain { id, domain });
	}
	Ok(map)
}

/// `presentSmtpProvider`: the API shape. Never includes the password.
pub fn present_smtp_provider(
	row: &SmtpProviderRow,
	domains: Option<&[SmtpProviderDomain]>,
) -> SmtpProvider {
	SmtpProvider {
		object: "smtp_provider",
		id: row.id.clone(),
		name: row.name.clone(),
		host: row.host.clone(),
		port: row.port,
		security: row.security.clone(),
		username: row.username.clone(),
		has_password: row.password_enc.as_deref().is_some_and(|p| !p.is_empty()),
		domains: domains.map(<[_]>::to_vec).unwrap_or_default(),
		status: row.status.clone(),
		last_tested_at: row.last_tested_at.map(iso),
		last_error: row.last_error.clone(),
		created_at: iso(row.created_at),
		updated_at: iso(row.updated_at),
	}
}

/// `findOrgSmtpProvider`: 404 unless the provider belongs to the
/// organization.
pub async fn find_org_smtp_provider<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
	id: &str,
) -> ApiResult<SmtpProviderRow> {
	db::find_in_org(db, organization_id, id)
		.await
		.map_err(ApiError::internal)?
		.ok_or_else(|| errors::not_found(id))
}

/// `Math.max(plan.maxSmtpProviders, getPlanLimits(plan.planId).maxSmtpProviders)`:
/// rows created before the column existed hold the default 0 (deploys use
/// `drizzle-kit push`, which skips the SQL backfill), so use the catalog cap.
pub fn plan_smtp_limit(plan_id: &str, max_smtp_providers: i32) -> i64 {
	let stored = i64::from(max_smtp_providers);
	match PlanId::parse(plan_id) {
		Some(plan) => stored.max(get_plan_limits(plan).max_smtp_providers),
		None => stored,
	}
}

/// `getSmtpProviderLimit`: `None` is unlimited (self-hosted); an
/// organization without a plan row gets 0.
pub async fn get_smtp_provider_limit<'e>(
	db: impl PgExecutor<'e>,
	organization_id: &str,
) -> ApiResult<Option<i64>> {
	if is_self_hosted() {
		return Ok(None);
	}
	let plan = db::org_plan_smtp_cap(db, organization_id)
		.await
		.map_err(ApiError::internal)?;
	Ok(Some(match plan {
		None => 0,
		Some((plan_id, max)) => plan_smtp_limit(&plan_id, max),
	}))
}

/// `assertSmtpProviderQuota`: lock the organization and refuse one more
/// provider over the plan cap. Runs inside the caller's transaction.
pub async fn assert_smtp_provider_quota(
	conn: &mut PgConnection,
	organization_id: &str,
) -> ApiResult<()> {
	let Some(limit) = get_smtp_provider_limit(&mut *conn, organization_id).await? else {
		return Ok(());
	};
	db::lock_org_quota(&mut *conn, organization_id)
		.await
		.map_err(ApiError::internal)?;
	let used = db::count_in_org(&mut *conn, organization_id)
		.await
		.map_err(ApiError::internal)?;
	if used >= limit {
		return Err(errors::limit_reached(used, limit));
	}
	Ok(())
}

/// Whether `resolve_public_target` failed on the lookup itself (the TS
/// `dns.promises.lookup` rejection, which is not an `SsrfBlockedError` and
/// so maps to `hostUnresolvable`) rather than refusing an address.
fn is_lookup_failure(error: &SsrfBlocked) -> bool {
	error.0.starts_with("DNS lookup failed for ")
		|| error.0.starts_with("DNS lookup timed out for ")
}

/// `resolveSmtpHost`: resolve the host and refuse private/reserved targets
/// so customers can't point the relay at internal infrastructure.
/// Self-hosted may relay to LAN. Reloop's own hosts (e.g. smtp.reloop.sh)
/// are refused too: relaying back into Reloop would bypass sender checks
/// and can loop.
pub async fn resolve_smtp_host(config: &Config, host: &str) -> ApiResult<ResolvedTarget> {
	resolve_smtp_host_with(config, host, is_self_hosted()).await
}

/// [`resolve_smtp_host`] with `SELF_HOSTED` given, for tests.
pub async fn resolve_smtp_host_with(
	config: &Config,
	host: &str,
	self_hosted: bool,
) -> ApiResult<ResolvedTarget> {
	if reserved_domains::is_reserved_domain_with(config, host, self_hosted) {
		return Err(errors::host_blocked(host));
	}
	resolve_public_target(host, self_hosted)
		.await
		.map_err(|error| {
			if is_lookup_failure(&error) {
				errors::host_unresolvable(host)
			} else {
				errors::host_blocked(host)
			}
		})
}

/// `assertSecurityAllowed`: plaintext relays would expose the password;
/// only self-hosters may opt in.
pub fn assert_security_allowed(security: SmtpSecurity) -> ApiResult<()> {
	assert_security_allowed_with(security, is_self_hosted())
}

/// [`assert_security_allowed`] with `SELF_HOSTED` given, for tests.
pub fn assert_security_allowed_with(security: SmtpSecurity, self_hosted: bool) -> ApiResult<()> {
	if security == SmtpSecurity::Plain && !self_hosted {
		return Err(errors::plaintext_not_allowed());
	}
	Ok(())
}

/// `encryptSmtpPassword`: `encryptSecretStrict`, or 500 when no key is set.
pub fn encrypt_smtp_password(secrets: &SecretCodec, password: &str) -> ApiResult<String> {
	secrets
		.encrypt_strict(password)
		.map_err(|_| errors::encryption_unavailable())
}

/// The stored password: `decryptSecretStrict`, or 500 when it cannot be
/// read.
pub fn decrypt_smtp_password(
	secrets: &SecretCodec,
	password_enc: Option<&str>,
) -> ApiResult<Option<String>> {
	match password_enc {
		Some(enc) if !enc.is_empty() => secrets
			.decrypt_strict(enc)
			.map(Some)
			.map_err(|_| errors::encryption_unavailable()),
		_ => Ok(None),
	}
}

#[cfg(test)]
mod tests {
	use reloop_webhook_delivery::secret::KeyState;

	use super::*;

	fn row() -> SmtpProviderRow {
		let at = crate::shared::rows::now();
		SmtpProviderRow {
			id: "smtp_abc".into(),
			organization_id: "org_1".into(),
			name: "SendGrid".into(),
			host: "smtp.sendgrid.net".into(),
			port: 587,
			security: "starttls".into(),
			username: Some("apikey".into()),
			password_enc: Some("enc:aa:bb:cc".into()),
			status: "unverified".into(),
			last_tested_at: None,
			last_error: None,
			created_at: at,
			updated_at: at,
		}
	}

	/// `presentSmtpProvider`: never exposes the stored password and lists
	/// relayed domains.
	#[test]
	fn present_never_exposes_the_password() {
		let domains = [SmtpProviderDomain {
			id: "domain_1".into(),
			domain: "example.com".into(),
		}];
		let out = present_smtp_provider(&row(), Some(&domains));
		assert!(out.has_password);
		assert_eq!(out.domains, domains);
		let json = serde_json::to_value(&out).unwrap();
		let text = json.to_string();
		assert!(!text.contains("enc:"));
		assert!(json.get("passwordEnc").is_none());
		let keys: Vec<&str> = json
			.as_object()
			.unwrap()
			.keys()
			.map(String::as_str)
			.collect();
		assert_eq!(
			keys,
			[
				"object",
				"id",
				"name",
				"host",
				"port",
				"security",
				"username",
				"hasPassword",
				"domains",
				"status",
				"lastTestedAt",
				"lastError",
				"createdAt",
				"updatedAt"
			]
		);
		assert_eq!(
			present_smtp_provider(&row(), None).domains,
			Vec::<SmtpProviderDomain>::new()
		);
	}

	/// Strict secret encryption.
	#[test]
	fn strict_secret_encryption() {
		// Throws instead of storing plaintext when no key is configured.
		let missing = SecretCodec::new(KeyState::Missing, true);
		assert_eq!(
			encrypt_smtp_password(&missing, "hunter2")
				.unwrap_err()
				.status,
			500
		);
		// Round-trips with a key.
		let codec = SecretCodec::new(KeyState::parse(Some(&"a".repeat(64))), false);
		let enc = encrypt_smtp_password(&codec, "hunter2").unwrap();
		assert!(enc.starts_with("enc:"));
		assert_eq!(
			decrypt_smtp_password(&codec, Some(&enc))
				.unwrap()
				.as_deref(),
			Some("hunter2")
		);
		// Refuses to treat plaintext as a decrypted secret.
		let error = decrypt_smtp_password(&codec, Some("hunter2")).unwrap_err();
		assert_eq!(error.body.message, "Secret storage is not configured");
		assert_eq!(decrypt_smtp_password(&codec, None).unwrap(), None);
	}

	/// `assertSecurityAllowed`.
	#[test]
	fn plaintext_only_when_self_hosted() {
		assert_eq!(
			assert_security_allowed_with(SmtpSecurity::Plain, false)
				.unwrap_err()
				.body
				.message,
			"Plaintext SMTP is not allowed"
		);
		assert!(assert_security_allowed_with(SmtpSecurity::Starttls, false).is_ok());
		assert!(assert_security_allowed_with(SmtpSecurity::Plain, true).is_ok());
	}

	/// `resolveSmtpHost`.
	#[tokio::test]
	async fn resolve_rejects_private_targets_on_hosted() {
		let config = Config::for_tests();
		for host in ["127.0.0.1", "10.0.0.5"] {
			let error = resolve_smtp_host_with(&config, host, false)
				.await
				.unwrap_err();
			assert_eq!(error.body.message, "SMTP host not allowed", "{host}");
			assert_eq!(error.status, 400);
		}
		// Reloop's own hosts are refused before any lookup.
		let reserved = format!("smtp.{}", config.host_domain);
		assert_eq!(
			resolve_smtp_host_with(&config, &reserved, false)
				.await
				.unwrap_err()
				.body
				.message,
			"SMTP host not allowed"
		);
	}

	#[tokio::test]
	async fn resolve_allows_lan_relays_when_self_hosted() {
		let config = Config::for_tests();
		let target = resolve_smtp_host_with(&config, "10.0.0.5", true)
			.await
			.unwrap();
		assert_eq!(target.pinned_ip.to_string(), "10.0.0.5");
	}

	#[tokio::test]
	async fn unresolvable_hosts_are_not_called_blocked() {
		let config = Config::for_tests();
		let error = resolve_smtp_host_with(&config, "no-such-host.invalid", false)
			.await
			.unwrap_err();
		assert_eq!(error.body.message, "SMTP host could not be resolved");
	}

	#[test]
	fn plan_limit_uses_the_catalog_floor() {
		assert_eq!(plan_smtp_limit("startup", 0), 3);
		assert_eq!(plan_smtp_limit("startup", 9), 9);
		assert_eq!(plan_smtp_limit("unknown", 4), 4);
	}
}
