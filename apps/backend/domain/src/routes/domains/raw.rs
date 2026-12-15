//! The values the TS create (and undelete) controller returned. The route
//! declares only a 201 schema, so Elysia answered them as is and the audit
//! hook (`afterResponse: auditLogHook`) recorded them as `metadata`: every
//! column the controller spread in (`fqdn`, `organizationId`, `deletedAt`,
//! ...), in the order the controller built them. `privateKey` is never
//! loaded.

use chrono::NaiveDateTime;
use reloop_service::billing::iso;
use serde_json::{Map, Value, json};

use crate::shared::rows::{DnsRecordRow, DomainRow};

fn date(at: Option<NaiveDateTime>) -> Value {
	at.map_or(Value::Null, |at| iso(at).into())
}

/// A `domain_dns_record` row as drizzle returned it (schema column order,
/// without `privateKey`).
pub fn dns_record(row: &DnsRecordRow) -> Value {
	json!({
		"id": row.id,
		"domainId": row.domain_id,
		"organizationId": row.organization_id,
		"userId": row.user_id,
		"recordType": row.record_type,
		"name": row.name,
		"status": row.status,
		"value": row.value,
		"ttl": row.ttl,
		"priority": row.priority,
		"recordTypeName": row.record_type_name,
		"purpose": row.purpose,
		"domain": row.domain,
		"fqdn": row.fqdn,
		"verificationError": row.verification_error,
		"deletedAt": date(row.deleted_at),
		"createdAt": iso(row.created_at),
		"updatedAt": iso(row.updated_at),
	})
}

/// A `domain` row as drizzle returned it (schema column order).
pub fn domain_row(row: &DomainRow) -> Map<String, Value> {
	let value = json!({
		"id": row.id,
		"domain": row.domain,
		"organizationId": row.organization_id,
		"userId": row.user_id,
		"status": row.status,
		"userVerifiedDomain": row.user_verified_domain,
		"systemVerified": row.system_verified,
		"customReturnPath": row.custom_return_path,
		"trackingSubdomain": row.tracking_subdomain,
		"isClickTrackingEnabled": row.is_click_tracking_enabled,
		"isOpenTrackingEnabled": row.is_open_tracking_enabled,
		"tls": row.tls,
		"smtpProviderId": row.smtp_provider_id,
		"isTrackingDomain": row.is_tracking_domain,
		"isSendingEmailEnabled": row.is_sending_email_enabled,
		"isReceivingEmailEnabled": row.is_receiving_email_enabled,
		"verificationFailedReason": row.verification_failed_reason,
		"deletedAt": date(row.deleted_at),
		"lastVerifiedAt": date(row.last_verified_at),
		"registeredAt": date(row.registered_at),
		"registrationAgeCheckedAt": date(row.registration_age_checked_at),
		"dailyCapOverride": row.daily_cap_override,
		"sendingBlockedAt": date(row.sending_blocked_at),
		"sendingBlockedMessage": row.sending_blocked_message,
		"sendingBlockedSource": row.sending_blocked_source,
		"createdAt": iso(row.created_at),
		"updatedAt": iso(row.updated_at),
	});
	match value {
		Value::Object(map) => map,
		_ => Map::new(),
	}
}

/// `{ key: row.key, ... }` for `keys`, in that order; `dnsRecords` is the
/// records, `object` is `"domain"` and `event` is `event`.
pub fn pick(row: &DomainRow, records: &[DnsRecordRow], keys: &[&str], event: &str) -> Value {
	let full = domain_row(row);
	let mut out = Map::new();
	for key in keys {
		let value = match *key {
			"dnsRecords" => Value::Array(records.iter().map(dns_record).collect()),
			"object" => "domain".into(),
			"event" => event.into(),
			other => full.get(other).cloned().unwrap_or(Value::Null),
		};
		out.insert((*key).to_string(), value);
	}
	Value::Object(out)
}

/// `finalizeDomainCreation_step6`'s object.
pub const CREATED_KEYS: &[&str] = &[
	"id",
	"domain",
	"status",
	"userVerifiedDomain",
	"systemVerified",
	"customReturnPath",
	"trackingSubdomain",
	"isClickTrackingEnabled",
	"isOpenTrackingEnabled",
	"tls",
	"isTrackingDomain",
	"isSendingEmailEnabled",
	"isReceivingEmailEnabled",
	"verificationFailedReason",
	"sendingBlockedAt",
	"sendingBlockedMessage",
	"lastVerifiedAt",
	"createdAt",
	"updatedAt",
	"dnsRecords",
	"object",
	"event",
];

/// `handleUndelete_step2`'s object.
pub const UNDELETED_KEYS: &[&str] = &[
	"id",
	"domain",
	"status",
	"userVerifiedDomain",
	"systemVerified",
	"customReturnPath",
	"trackingSubdomain",
	"isClickTrackingEnabled",
	"isOpenTrackingEnabled",
	"tls",
	"isTrackingDomain",
	"isSendingEmailEnabled",
	"isReceivingEmailEnabled",
	"verificationFailedReason",
	"lastVerifiedAt",
	"createdAt",
	"updatedAt",
	"dnsRecords",
	"object",
	"event",
];
