//! A port of `lib/relay-domain.ts` (group `smtp_providers`).
//!
//! A relay domain must prove DNS control (the ownership TXT) before it goes
//! live. Relay mail leaves from the customer's own server, so Reloop needs
//! no sending DNS, but without any proof any org could claim any unclaimed
//! name and send "as" it through Reloop. The live send check (and /verify)
//! flips the row to active once the TXT resolves.

use reloop_service::{ApiError, ApiResult, bus::events};
use serde_json::json;
use sqlx::{PgConnection, Row};

use crate::{
	config::{Config, constants},
	errors::domain as domain_errors,
	shared::{
		dbl::apply_spamhaus_dbl_check,
		ownership::{OwnershipTarget, add_ownership_record},
		reserved_domains::is_reserved_domain,
		rows::{new_domain_id, now},
	},
	state::AppState,
};

/// `normalizeRelayDomain`.
pub fn normalize_relay_domain(config: &Config, input: &str) -> ApiResult<String> {
	let lower = input.trim().to_lowercase();
	let name = lower.strip_suffix('.').unwrap_or(&lower).to_string();
	if name.starts_with("www.") {
		return Err(domain_errors::invalid_domain(
			input,
			Some(
				"Domains starting with 'www.' are not supported. Use the domain you send from, e.g. example.com.",
			),
		));
	}
	if is_reserved_domain(config, &name) {
		return Err(domain_errors::invalid_domain(
			input,
			Some(&format!(
				"\"{input}\" is reserved for Reloop platform mail."
			)),
		));
	}
	Ok(name)
}

/// The settings `relayActivation` returns, as the `.set({...})` they are
/// spread into. `None` leaves the column as it is (a key the TS omitted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaySettings {
	/// `pending` or `active`.
	pub status: &'static str,
	pub system_verified: bool,
	pub user_verified_domain: bool,
	// verificationFailedReason: null and isSendingEmailEnabled: true are
	// always set.
	pub is_receiving_email_enabled: Option<bool>,
	pub is_click_tracking_enabled: Option<bool>,
	pub is_open_tracking_enabled: Option<bool>,
	pub is_tracking_domain: Option<bool>,
}

/// `UNVERIFIED_RELAY`.
pub const UNVERIFIED_RELAY: RelaySettings = RelaySettings {
	status: "pending",
	system_verified: false,
	user_verified_domain: false,
	is_receiving_email_enabled: Some(false),
	is_click_tracking_enabled: Some(false),
	is_open_tracking_enabled: Some(false),
	is_tracking_domain: Some(false),
};

/// `relayActivation`: settings to apply when an existing domain switches to
/// a relay. A domain that already proved DNS control stays live; receiving
/// and tracking stay on only if their DNS record is already verified,
/// otherwise the live send check would fail the domain. An unverified
/// domain gets an ownership TXT and stays pending until it verifies.
pub async fn relay_activation(
	conn: &mut PgConnection,
	domain_id: &str,
) -> ApiResult<RelaySettings> {
	let row = sqlx::query(
		"SELECT organization_id, user_id, domain, status::text AS status, system_verified \
		 FROM domain WHERE id = $1 LIMIT 1",
	)
	.bind(domain_id)
	.fetch_optional(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	if let Some(row) = row {
		let status: String = row.try_get("status").map_err(ApiError::internal)?;
		let system_verified: bool = row.try_get("system_verified").map_err(ApiError::internal)?;
		if !(status == "active" && system_verified) {
			let organization_id: String =
				row.try_get("organization_id").map_err(ApiError::internal)?;
			let user_id: String = row.try_get("user_id").map_err(ApiError::internal)?;
			let domain: String = row.try_get("domain").map_err(ApiError::internal)?;
			add_ownership_record(
				conn,
				OwnershipTarget {
					domain_id,
					organization_id: &organization_id,
					user_id: &user_id,
					domain: &domain,
				},
			)
			.await
			.map_err(ApiError::internal)?;
			return Ok(UNVERIFIED_RELAY);
		}
	}

	let records: Vec<(String, String)> = sqlx::query_as(
		"SELECT record_type::text, status::text FROM domain_dns_record \
		 WHERE domain_id = $1 AND deleted_at IS NULL",
	)
	.bind(domain_id)
	.fetch_all(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	let verified = |kind: &str| {
		records
			.iter()
			.any(|(record_type, status)| record_type == kind && status == "active")
	};
	let keep_receiving = verified("MX");
	let keep_tracking = verified("CNAME");
	let off = |keep: bool| if keep { None } else { Some(false) };
	Ok(RelaySettings {
		status: "active",
		system_verified: true,
		user_verified_domain: true,
		is_receiving_email_enabled: off(keep_receiving),
		is_click_tracking_enabled: off(keep_tracking),
		is_open_tracking_enabled: off(keep_tracking),
		is_tracking_domain: off(keep_tracking),
	})
}

/// What happened to the domain (`RelayDomainResult.event`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayDomainEvent {
	Created,
	Undeleted,
	Attached,
}

/// `RelayDomainResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayDomainResult {
	pub domain_id: String,
	pub domain: String,
	pub event: RelayDomainEvent,
}

/// `attachRelayDomain`'s arguments.
#[derive(Debug, Clone, Copy)]
pub struct AttachRelayDomain<'a> {
	pub organization_id: &'a str,
	pub user_id: &'a str,
	pub domain_name: &'a str,
	pub smtp_provider_id: &'a str,
}

/// `.update(domain).set({ smtpProviderId, ...settings, [deletedAt: null,
/// lastVerifiedAt: null] })`.
async fn apply_settings(
	conn: &mut PgConnection,
	domain_id: &str,
	smtp_provider_id: &str,
	settings: &RelaySettings,
	revive: bool,
) -> ApiResult<()> {
	sqlx::query(
		"UPDATE domain SET smtp_provider_id = $2, status = $3::domain_status, \
		 system_verified = $4, user_verified_domain = $5, verification_failed_reason = NULL, \
		 is_sending_email_enabled = true, \
		 is_receiving_email_enabled = COALESCE($6, is_receiving_email_enabled), \
		 is_click_tracking_enabled = COALESCE($7, is_click_tracking_enabled), \
		 is_open_tracking_enabled = COALESCE($8, is_open_tracking_enabled), \
		 is_tracking_domain = COALESCE($9, is_tracking_domain), \
		 last_verified_at = CASE WHEN $10 THEN NULL ELSE last_verified_at END, \
		 deleted_at = CASE WHEN $10 THEN NULL ELSE deleted_at END, \
		 updated_at = $11 \
		 WHERE id = $1",
	)
	.bind(domain_id)
	.bind(smtp_provider_id)
	.bind(settings.status)
	.bind(settings.system_verified)
	.bind(settings.user_verified_domain)
	.bind(settings.is_receiving_email_enabled)
	.bind(settings.is_click_tracking_enabled)
	.bind(settings.is_open_tracking_enabled)
	.bind(settings.is_tracking_domain)
	.bind(revive)
	.bind(now())
	.execute(conn)
	.await
	.map_err(ApiError::internal)?;
	Ok(())
}

/// `attachRelayDomain`: make `domain_name` send through the given relay:
/// reuse the org's domain if it exists, revive a soft-deleted one, or
/// create it. Relay domains need no Reloop sending DNS, only the ownership
/// TXT: a new or revived domain stays pending until it verifies. Runs
/// inside the caller's transaction; call [`publish_relay_domain_event`]
/// after commit.
pub async fn attach_relay_domain(
	conn: &mut PgConnection,
	config: &Config,
	args: AttachRelayDomain<'_>,
) -> ApiResult<RelayDomainResult> {
	let name = normalize_relay_domain(config, args.domain_name)?;

	let active: Option<(String, String)> = sqlx::query_as(
		"SELECT id, domain FROM domain \
		 WHERE lower(domain) = $1 AND organization_id = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(&name)
	.bind(args.organization_id)
	.fetch_optional(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	if let Some((id, domain)) = active {
		let settings = relay_activation(conn, &id).await?;
		apply_settings(conn, &id, args.smtp_provider_id, &settings, false).await?;
		return Ok(RelayDomainResult {
			domain_id: id,
			domain,
			event: RelayDomainEvent::Attached,
		});
	}

	let deleted: Option<(String, String)> = sqlx::query_as(
		"SELECT id, domain FROM domain WHERE lower(domain) = $1 AND organization_id = $2 LIMIT 1",
	)
	.bind(&name)
	.bind(args.organization_id)
	.fetch_optional(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	if let Some((id, domain)) = deleted {
		apply_settings(conn, &id, args.smtp_provider_id, &UNVERIFIED_RELAY, true).await?;
		add_relay_ownership_record(conn, &id, &name, &args).await?;
		return Ok(RelayDomainResult {
			domain_id: id,
			domain,
			event: RelayDomainEvent::Undeleted,
		});
	}

	let settings = UNVERIFIED_RELAY;
	let created: Option<(String, String)> = sqlx::query_as(
		"INSERT INTO domain (id, domain, organization_id, user_id, status, system_verified, \
		 user_verified_domain, verification_failed_reason, is_sending_email_enabled, \
		 is_receiving_email_enabled, is_click_tracking_enabled, is_open_tracking_enabled, \
		 is_tracking_domain, smtp_provider_id, last_verified_at, custom_return_path, \
		 tracking_subdomain) \
		 VALUES ($1, $2, $3, $4, $5::domain_status, $6, $7, NULL, true, $8, $9, $10, $11, $12, \
		 NULL, $13, $14) RETURNING id, domain",
	)
	.bind(new_domain_id())
	.bind(&name)
	.bind(args.organization_id)
	.bind(args.user_id)
	.bind(settings.status)
	.bind(settings.system_verified)
	.bind(settings.user_verified_domain)
	.bind(settings.is_receiving_email_enabled)
	.bind(settings.is_click_tracking_enabled)
	.bind(settings.is_open_tracking_enabled)
	.bind(settings.is_tracking_domain)
	.bind(args.smtp_provider_id)
	.bind(constants::DEFAULT_CUSTOM_RETURN_PATH)
	.bind(constants::DEFAULT_TRACKING_SUBDOMAIN)
	.fetch_optional(&mut *conn)
	.await
	.map_err(ApiError::internal)?;
	let Some((id, domain)) = created else {
		return Err(domain_errors::database_error("Failed to create domain"));
	};
	add_relay_ownership_record(conn, &id, &name, &args).await?;
	Ok(RelayDomainResult {
		domain_id: id,
		domain,
		event: RelayDomainEvent::Created,
	})
}

/// `addRelayOwnershipRecord` (`name` is `normalizeRelayDomain(domainName)`).
async fn add_relay_ownership_record(
	conn: &mut PgConnection,
	domain_id: &str,
	name: &str,
	args: &AttachRelayDomain<'_>,
) -> ApiResult<()> {
	add_ownership_record(
		conn,
		OwnershipTarget {
			domain_id,
			organization_id: args.organization_id,
			user_id: args.user_id,
			domain: name,
		},
	)
	.await
	.map_err(ApiError::internal)
}

/// `publishRelayDomainEvent`: relay domains skip the usual DNS setup, so
/// check the blocklist here, then publish `domain.created`,
/// `domain.undelete` or `domain.updated` (`{domainId, domain,
/// organizationId}`).
pub async fn publish_relay_domain_event(
	state: &AppState,
	organization_id: &str,
	result: &RelayDomainResult,
) -> anyhow::Result<()> {
	apply_spamhaus_dbl_check(&state.db, &state.dbl, &result.domain_id, &result.domain).await;
	let payload = json!({
		"domainId": result.domain_id,
		"domain": result.domain,
		"organizationId": organization_id,
	});
	let subject = match result.event {
		RelayDomainEvent::Created => events::DOMAIN_CREATED,
		RelayDomainEvent::Undeleted => events::DOMAIN_UNDELETED,
		RelayDomainEvent::Attached => events::DOMAIN_UPDATED,
	};
	state.bus.publish(subject, &payload).await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::test_support::with_db;

	/// `normalizeRelayDomain`.
	#[test]
	fn normalizes_and_rejects_www() {
		let config = Config::for_tests();
		assert_eq!(
			normalize_relay_domain(&config, "  Mail.Example.COM. ").unwrap(),
			"mail.example.com"
		);
		let www = normalize_relay_domain(&config, "www.example.com").unwrap_err();
		assert_eq!(www.status, 400);
		assert!(www.body.message.starts_with("Domains starting with 'www.'"));
		let reserved = normalize_relay_domain(&config, "Smtp.Reloop.sh").unwrap_err();
		assert_eq!(
			reserved.body.message,
			"\"Smtp.Reloop.sh\" is reserved for Reloop platform mail."
		);
	}

	async fn insert_domain(
		conn: &mut PgConnection,
		org: &str,
		user: &str,
		name: &str,
		status: &str,
		system_verified: bool,
	) -> String {
		let id = new_domain_id();
		sqlx::query(
			"INSERT INTO domain (id, domain, organization_id, user_id, status, system_verified) \
			 VALUES ($1, $2, $3, $4, $5::domain_status, $6)",
		)
		.bind(&id)
		.bind(name)
		.bind(org)
		.bind(user)
		.bind(status)
		.bind(system_verified)
		.execute(conn)
		.await
		.unwrap();
		id
	}

	async fn ownership_fqdns(conn: &mut PgConnection, domain_id: &str) -> Vec<String> {
		sqlx::query_scalar(
			"SELECT fqdn FROM domain_dns_record \
			 WHERE domain_id = $1 AND record_type_name = 'OWNERSHIP' AND deleted_at IS NULL",
		)
		.bind(domain_id)
		.fetch_all(conn)
		.await
		.unwrap()
	}

	/// `relay-domain.test.ts`: an unclaimed, unverified domain stays
	/// pending with an ownership TXT.
	#[tokio::test]
	async fn unverified_domain_stays_pending_with_an_ownership_txt() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("relay_a").await;
			let mut conn = fx.state.db.acquire().await.unwrap();
			let name = format!("{}-unclaimed.example", fx.tag.replace('_', "-"));
			let id = insert_domain(&mut conn, &org, &user, &name, "pending", false).await;
			let settings = relay_activation(&mut conn, &id).await.unwrap();
			assert_eq!(settings.status, "pending");
			assert!(!settings.system_verified);
			assert_eq!(
				ownership_fqdns(&mut conn, &id).await,
				[format!("_reloop-verification.{name}")]
			);
		})
		.await;
	}

	/// An already verified domain stays live.
	#[tokio::test]
	async fn verified_domain_stays_live() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("relay_b").await;
			let mut conn = fx.state.db.acquire().await.unwrap();
			let name = format!("{}-mine.example", fx.tag.replace('_', "-"));
			let id = insert_domain(&mut conn, &org, &user, &name, "active", true).await;
			let settings = relay_activation(&mut conn, &id).await.unwrap();
			assert_eq!(settings.status, "active");
			// No MX / CNAME verified: receiving and tracking are switched off.
			assert_eq!(settings.is_receiving_email_enabled, Some(false));
			assert_eq!(settings.is_tracking_domain, Some(false));
			assert!(ownership_fqdns(&mut conn, &id).await.is_empty());
		})
		.await;
	}

	/// A brand-new relay domain is created pending, not active.
	#[tokio::test]
	async fn new_relay_domain_is_created_pending() {
		with_db(|fx| async move {
			let (org, user) = fx.new_org_with_owner("relay_c").await;
			let config = fx.state.config.clone();
			let mut conn = fx.state.db.acquire().await.unwrap();
			let provider_id = super::super::db::insert(
				&mut conn,
				super::super::db::NewSmtpProvider {
					organization_id: &org,
					name: "relay",
					host: "smtp.example.com",
					port: 587,
					security: "starttls",
					username: "u",
					password_enc: "enc:x",
				},
			)
			.await
			.unwrap()
			.id;
			let name = format!("{}-brand-new.example", fx.tag.replace('_', "-"));
			let result = attach_relay_domain(
				&mut conn,
				&config,
				AttachRelayDomain {
					organization_id: &org,
					user_id: &user,
					domain_name: &name.to_uppercase(),
					smtp_provider_id: &provider_id,
				},
			)
			.await
			.unwrap();
			assert_eq!(result.event, RelayDomainEvent::Created);
			assert_eq!(result.domain, name);
			let (status, verified, last_verified, provider): (
				String,
				bool,
				Option<chrono::NaiveDateTime>,
				Option<String>,
			) = sqlx::query_as(
				"SELECT status::text, system_verified, last_verified_at, smtp_provider_id \
				 FROM domain WHERE id = $1",
			)
			.bind(&result.domain_id)
			.fetch_one(&mut *conn)
			.await
			.unwrap();
			assert_eq!(status, "pending");
			assert!(!verified);
			assert_eq!(last_verified, None);
			assert_eq!(provider.as_deref(), Some(provider_id.as_str()));
			assert_eq!(ownership_fqdns(&mut conn, &result.domain_id).await.len(), 1);

			// Attaching again reuses the live row ("attached"), no second TXT.
			let again = attach_relay_domain(
				&mut conn,
				&config,
				AttachRelayDomain {
					organization_id: &org,
					user_id: &user,
					domain_name: &name,
					smtp_provider_id: &provider_id,
				},
			)
			.await
			.unwrap();
			assert_eq!(again.event, RelayDomainEvent::Attached);
			assert_eq!(again.domain_id, result.domain_id);
			assert_eq!(ownership_fqdns(&mut conn, &result.domain_id).await.len(), 1);

			// A soft-deleted row is revived ("undeleted").
			sqlx::query("UPDATE domain SET deleted_at = now() WHERE id = $1")
				.bind(&result.domain_id)
				.execute(&mut *conn)
				.await
				.unwrap();
			let revived = attach_relay_domain(
				&mut conn,
				&config,
				AttachRelayDomain {
					organization_id: &org,
					user_id: &user,
					domain_name: &name,
					smtp_provider_id: &provider_id,
				},
			)
			.await
			.unwrap();
			assert_eq!(revived.event, RelayDomainEvent::Undeleted);
			assert_eq!(revived.domain_id, result.domain_id);
		})
		.await;
	}
}
