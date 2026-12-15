//! `POST /v1/create` (TS: `routes/domain/create-domain/*`).
//! Route limit `route_limit::CREATE`; audit `audit::CREATED`.
//!
//! The TS route declared its response schema for 201 only and never set the
//! status, so Elysia answered **200** and skipped the schema normalization:
//! the body is the controller's object as built (every DNS record column
//! but `privateKey`, `object` and `event` last). The OpenAPI document keeps
//! the TS's 201 entry.
//!
//! The controller's steps: 1 check existing, 2 undelete a soft-deleted row,
//! 3 generate the DNS records, 4 insert the domain (quota under an advisory
//! lock), 5 insert its DNS records, then the ownership TXT when another org
//! holds the name, the Spamhaus DBL check, and 6 read it back and publish
//! `domain.created`.

use axum::{
	extract::State,
	http::StatusCode,
	response::{IntoResponse, Response},
};
use reloop_send::domain_age_cap::{get_registrar_creation_date, parse_js_date};
use reloop_service::{ApiError, ApiResult, auth::Auth, bus::events};
use serde_json::{Value, json};

use super::{
	db::{self, DomainSettings, NewDnsRecord},
	models::{CreateDomainBody, CreateDomainInput, DomainResponse},
	quota::assert_custom_domain_quota,
	raw,
	respond::{self, Audited},
};
use crate::{
	audit::{self, RequestInfo},
	config::constants::{DEFAULT_CUSTOM_RETURN_PATH, DEFAULT_TRACKING_SUBDOMAIN},
	errors,
	extract::{ElysiaBody, body_as},
	route_limit,
	shared::{
		dbl::apply_spamhaus_dbl_check,
		dns_record_generator::{
			GeneratedRecord, SendingRecords, generate_all_dns_records,
			generate_receiving_mx_record_for_domain, generate_tracking_cname_record,
		},
		domain_formatter::{get_custom_return_path_sub_string, get_domain_host},
		ownership::{OwnershipTarget, ensure_ownership_record},
		reserved_domains::is_reserved_domain,
		rows::{DomainRow, new_domain_id, now},
	},
	state::AppState,
};

/// `DOMAIN_CREATE_WEBHOOK_EVENT.id`.
pub const DOMAIN_CREATE_EVENT: &str = "domain.create";
/// `DOMAIN_UNDELETE_WEBHOOK_EVENT.id`.
pub const DOMAIN_UNDELETE_EVENT: &str = "domain.undelete";

/// Create Domain
///
/// Creates a new domain
#[utoipa::path(
	post,
	path = "/v1/create",
	tag = "Domains",
	operation_id = "postApiDomainV1Create",
	request_body = CreateDomainBody,
	responses(
		(status = 201, body = DomainResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 402, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 409, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = [])),
)]
pub async fn create_domain(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	ElysiaBody(body): ElysiaBody,
) -> Response {
	// Elysia validated the body (and filled its defaults) before the rate
	// limit and the audit hook ran: a refused body is neither audited nor
	// counted.
	let input = match body_as::<CreateDomainBody>(&body, true).and_then(CreateDomainBody::validate)
	{
		Ok(input) => input,
		Err(error) => return error.into_response(),
	};
	let audit_body = input.audit_body();
	let organization_id = ctx.organization_id.clone().unwrap_or_default();
	let user_id = ctx.user_id.clone();
	respond::limited(
		&state,
		&ctx,
		&request,
		Some(&audit_body),
		&audit::CREATED,
		// The route declares only a 201 schema and never sets the status, so
		// Elysia answered 200 with the controller's value as is (no schema
		// normalization; see the module docs).
		StatusCode::OK,
		&route_limit::CREATE,
		async {
			let result = create_domain_controller(&state, &organization_id, &user_id, &input).await;
			if let Err(error) = &result {
				tracing::error!(message = %error.body.message, "Error creating domain");
			}
			result
		},
	)
	.await
}

/// `createDomainController`.
pub async fn create_domain_controller(
	state: &AppState,
	organization_id: &str,
	user_id: &str,
	input: &CreateDomainInput,
) -> ApiResult<Audited<Value>> {
	let domain = input.domain.as_str();
	// Fixed server defaults, not accepted from the API body.
	let custom_return_path = DEFAULT_CUSTOM_RETURN_PATH;
	let tracking_subdomain = DEFAULT_TRACKING_SUBDOMAIN;

	if domain
		.get(..4)
		.is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
	{
		return Err(errors::domain::invalid_domain(
			domain,
			Some(
				"Domains starting with 'www.' are not supported. Please use a root domain or a non-www subdomain.",
			),
		));
	}
	if is_reserved_domain(&state.config, domain) {
		return Err(errors::domain::invalid_domain(
			domain,
			Some(&format!(
				"\"{domain}\" is reserved for Reloop platform mail and cannot be added as a customer domain."
			)),
		));
	}

	let settings = DomainSettings {
		custom_return_path,
		tracking_subdomain,
		click_tracking: input.click_tracking,
		open_tracking: input.open_tracking,
		tls: input.tls.as_str(),
		sending_email: input.sending_email,
		receiving_email: input.receiving_email,
		registered_at: None,
	};

	// Step 1: check if the domain already exists.
	let deleted_domain = check_existing_domain(state, domain, organization_id).await?;

	// Step 2: undelete it if it was deleted before.
	if let Some(deleted_domain) = deleted_domain {
		let undeleted =
			handle_undelete(state, &deleted_domain, organization_id, domain, settings).await?;
		let undeleted_id = undeleted.raw["id"].as_str().unwrap_or_default().to_string();
		let undeleted_name = undeleted.raw["domain"]
			.as_str()
			.unwrap_or_default()
			.to_string();
		apply_spamhaus_dbl_check(&state.db, &state.dbl, &undeleted_id, &undeleted_name).await;
		return Ok(undeleted);
	}

	// Step 3: generate the DNS records.
	let generated = generate_dns_records(state, domain, tracking_subdomain).await?;

	// Step 4: create the domain row.
	let domain_id = create_domain_entry(state, user_id, organization_id, domain, settings).await?;

	// Step 5: create its DNS records.
	create_dns_records(
		state,
		&domain_id,
		organization_id,
		user_id,
		domain,
		&generated,
	)
	.await?;

	// Already added in another org: anyone may add it, but only an org that
	// publishes this ownership TXT can verify it (and take it over).
	let mut conn = state.db.acquire().await.map_err(ApiError::internal)?;
	ensure_ownership_record(
		&mut conn,
		OwnershipTarget {
			domain_id: &domain_id,
			organization_id,
			user_id,
			domain,
		},
	)
	.await
	.map_err(ApiError::internal)?;
	drop(conn);

	apply_spamhaus_dbl_check(&state.db, &state.dbl, &domain_id, domain).await;

	// Step 6: read it back and announce it.
	finalize_domain_creation(state, &domain_id, organization_id, domain).await
}

/// `checkExistingDomain_step1`: 409 if the org already has the name (live,
/// compared lower-case); else the soft-deleted row to revive, exact name
/// first. There is no unique constraint on (organization_id, domain): this
/// check is the gate.
async fn check_existing_domain(
	state: &AppState,
	domain: &str,
	organization_id: &str,
) -> ApiResult<Option<DomainRow>> {
	let normalized = domain.trim().to_lowercase();
	if db::find_live_by_lower_name(&state.db, &normalized, organization_id)
		.await
		.map_err(ApiError::internal)?
		.is_some()
	{
		return Err(errors::domain::domain_already_exists(domain));
	}
	if let Some(row) = db::find_by_exact_name(&state.db, domain, organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Ok(Some(row));
	}
	db::find_by_lower_name(&state.db, &normalized, organization_id)
		.await
		.map_err(ApiError::internal)
}

/// The RDAP registration date as a timestamp (fail-open: `None`).
async fn registrar_created_at(domain: &str) -> Option<chrono::NaiveDateTime> {
	get_registrar_creation_date(domain)
		.await
		.and_then(|created| parse_js_date(&created))
		.map(|at| at.naive_utc())
}

/// `handleUndelete_step2`: revive the row and its DNS records (quota under
/// the same lock), re-add the ownership TXT if another org holds the name
/// now, read it back and publish `domain.undelete`.
async fn handle_undelete(
	state: &AppState,
	deleted_domain: &DomainRow,
	organization_id: &str,
	domain: &str,
	mut settings: DomainSettings<'_>,
) -> ApiResult<Audited<Value>> {
	let domain_id = deleted_domain.id.as_str();
	let now = now();

	// Refresh the stored registrar age; fail-open like creation.
	settings.registered_at = deleted_domain.registered_at;
	if let Some(at) = registrar_created_at(domain).await {
		settings.registered_at = Some(at);
	}

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	assert_custom_domain_quota(&mut tx, organization_id).await?;
	db::undelete_domain(&mut tx, domain_id, &settings, now)
		.await
		.map_err(ApiError::internal)?;
	db::undelete_dns_records(&mut tx, domain_id, now)
		.await
		.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;

	// Held by another org since it was deleted here: prove ownership again.
	let mut conn = state.db.acquire().await.map_err(ApiError::internal)?;
	ensure_ownership_record(
		&mut conn,
		OwnershipTarget {
			domain_id,
			organization_id,
			user_id: &deleted_domain.user_id,
			domain: &deleted_domain.domain,
		},
	)
	.await
	.map_err(ApiError::internal)?;
	drop(conn);

	let Some(undeleted) = db::find_live_by_name_with_records(&state.db, domain, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain::failed_to_undelete(domain));
	};

	state
		.bus
		.publish(
			events::DOMAIN_UNDELETED,
			&json!({ "domainId": domain_id, "domain": domain, "organizationId": organization_id }),
		)
		.await
		.map_err(ApiError::internal)?;

	let row = &undeleted.domain;
	let records = &undeleted.dns_records;
	let raw = raw::pick(row, records, raw::UNDELETED_KEYS, DOMAIN_UNDELETE_EVENT);
	Ok(Audited {
		body: raw.clone(),
		raw,
	})
}

/// `generateDnsRecords_step3`'s result.
#[derive(Debug, Clone)]
pub struct GeneratedDnsRecords {
	pub dns_records: SendingRecords,
	pub receiving_mx_record: GeneratedRecord,
	pub tracking_record: GeneratedRecord,
}

/// `generateDnsRecords_step3`: SPF, DKIM (a new key pair), DMARC, the
/// receiving MX on the domain itself (`user@domain` is delivered to
/// `inbound.{HOST_DOMAIN}`), and the tracking CNAME.
pub async fn generate_dns_records(
	state: &AppState,
	domain: &str,
	tracking_subdomain: &str,
) -> ApiResult<GeneratedDnsRecords> {
	let dns_records = generate_all_dns_records(&state.config, domain)
		.await
		.map_err(ApiError::internal)?;
	let receiving_mx_record = generate_receiving_mx_record_for_domain(&state.config, domain, None);
	let tracking_record = generate_tracking_cname_record(
		&state.config,
		&get_custom_return_path_sub_string(domain, tracking_subdomain),
		&get_domain_host(domain),
	);
	Ok(GeneratedDnsRecords {
		dns_records,
		receiving_mx_record,
		tracking_record,
	})
}

/// `createDomainEntry_step4`: the registrar age is captured once here (RDAP
/// `registration` event, fail-open) so the send path reads the stored value;
/// the insert runs under the quota lock.
async fn create_domain_entry(
	state: &AppState,
	user_id: &str,
	organization_id: &str,
	domain: &str,
	mut settings: DomainSettings<'_>,
) -> ApiResult<String> {
	let domain_id = new_domain_id();
	settings.registered_at = registrar_created_at(domain).await;

	let mut tx = state.db.begin().await.map_err(ApiError::internal)?;
	assert_custom_domain_quota(&mut tx, organization_id).await?;
	db::insert_domain(
		&mut tx,
		&domain_id,
		user_id,
		organization_id,
		domain,
		&settings,
		now(),
	)
	.await
	.map_err(ApiError::internal)?;
	tx.commit().await.map_err(ApiError::internal)?;
	Ok(domain_id)
}

/// `createDnsRecords_step5`: DKIM, SPF, DMARC (sending), the receiving MX
/// and the tracking CNAME, in one insert.
pub async fn create_dns_records(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	user_id: &str,
	domain: &str,
	generated: &GeneratedDnsRecords,
) -> ApiResult<()> {
	let records = [
		NewDnsRecord {
			record: &generated.dns_records.dkim_record,
			record_type_name: "DKIM",
			purpose: "sending",
			with_private_key: true,
			with_priority: true,
		},
		NewDnsRecord {
			record: &generated.dns_records.spf_record,
			record_type_name: "SPF",
			purpose: "sending",
			with_private_key: false,
			with_priority: false,
		},
		NewDnsRecord {
			record: &generated.dns_records.dmarc_record,
			record_type_name: "DMARC",
			purpose: "sending",
			with_private_key: false,
			with_priority: false,
		},
		NewDnsRecord {
			record: &generated.receiving_mx_record,
			record_type_name: "MX",
			purpose: "receiving",
			with_private_key: false,
			with_priority: true,
		},
		NewDnsRecord {
			record: &generated.tracking_record,
			record_type_name: "CNAME",
			purpose: "tracking",
			with_private_key: false,
			with_priority: true,
		},
	];
	db::insert_dns_records(
		&state.db,
		domain_id,
		organization_id,
		user_id,
		domain,
		&records,
	)
	.await
	.map_err(ApiError::internal)
}

/// `finalizeDomainCreation_step6`.
async fn finalize_domain_creation(
	state: &AppState,
	domain_id: &str,
	organization_id: &str,
	domain: &str,
) -> ApiResult<Audited<Value>> {
	let Some(created) = db::find_live_by_name_with_records(&state.db, domain, organization_id)
		.await
		.map_err(ApiError::internal)?
	else {
		return Err(errors::domain::database_error(
			"Failed to fetch domain with DNS records after creation",
		));
	};

	state
		.bus
		.publish(
			events::DOMAIN_CREATED,
			&json!({ "domainId": domain_id, "domain": domain, "organizationId": organization_id }),
		)
		.await
		.map_err(ApiError::internal)?;

	let row = &created.domain;
	let records = &created.dns_records;
	let raw = raw::pick(row, records, raw::CREATED_KEYS, DOMAIN_CREATE_EVENT);
	Ok(Audited {
		body: raw.clone(),
		raw,
	})
}
