//! `domain-age`: registration age over RDAP, combined with the SPF / DMARC /
//! MX picture, as cold-domain sending guidance. Port of
//! `routes/tools/domain-age`. Cached for an hour under `domain-age`
//! (status envelope); a miss costs 30 units of the global DNS budget.
//!
//! [`rdap`] is shared with `domain_reputation`. Registrable domains come
//! from the shared `tldts` 7.4.11 list in `lookalike_watch::psl`.

pub mod evaluate;
pub mod rdap;

use std::{collections::HashMap, future::Future, time::Instant};

use axum::{
	Json,
	body::Bytes,
	extract::{Query, State, rejection::QueryRejection},
};
use chrono::Utc;
use reloop_dns::DnsResolver;
use reloop_service::{ApiError, ApiResult, error::ApiErrorBody};
use reloop_webhook_delivery::http::PinnedClient;
use serde::Deserialize;
use utoipa::ToSchema;

use self::{
	evaluate::{DomainAgeReport, EmailSetup, EvaluateInput, Nameservers},
	rdap::ParsedRdap,
};
use crate::{
	config::limits::dns_cost,
	fanout::{CacheShape, FanoutSpec},
	routes::tools::{
		auth_checker::{DomainAuthReport, check_domain_auth, clean_domain_input, validate_domain},
		dns_lookup::providers::detect_dns_provider,
		lookalike_watch::psl,
		spam_check::{
			js,
			request::{self, Input},
		},
	},
	state::AppState,
};

const SPEC: FanoutSpec = FanoutSpec {
	tool: "domain-age",
	ttl_seconds: 3600,
	dns_cost: dns_cost::DOMAIN_AGE,
	shape: CacheShape::StatusEnvelope,
};
const LINK: &str = "https://reloop.sh/tools/domain-age";
const INVALID_MESSAGE: &str = "Please enter a valid domain name (e.g. acme.com). An IP address does not have registration age.";

/// `domainAgeBody`.
#[derive(Debug, Deserialize, ToSchema)]
#[allow(dead_code)]
pub struct DomainAgeBody {
	/// The domain name or URL to check registration age and email readiness for.
	#[schema(min_length = 1, max_length = 255, example = "github.com")]
	domain: String,
}

/// What a domain-age check asks the outside world.
pub trait AgeLookups: Sync {
	/// RDAP for the registrable domain.
	fn rdap(&self, registrable_domain: &str) -> impl Future<Output = ParsedRdap> + Send;
	/// The auth-checker report, `None` when it failed.
	fn auth(&self, domain: &str) -> impl Future<Output = Option<DomainAuthReport>> + Send;
	/// NS names (empty on any failure).
	fn ns(&self, domain: &str) -> impl Future<Output = Vec<String>> + Send;
}

/// Production lookups: public DNS and the pinned HTTP client.
pub struct LiveLookups<'a> {
	pub dns: &'a DnsResolver,
	pub http: &'a PinnedClient,
}

impl AgeLookups for LiveLookups<'_> {
	async fn rdap(&self, registrable_domain: &str) -> ParsedRdap {
		let bootstrap = rdap::load_bootstrap(self.http).await;
		rdap::fetch_for_domain(self.http, registrable_domain, &bootstrap).await
	}

	async fn auth(&self, domain: &str) -> Option<DomainAuthReport> {
		check_domain_auth(self.dns, domain, None).await.ok()
	}

	async fn ns(&self, domain: &str) -> Vec<String> {
		self.dns.ns(domain).await.records()
	}
}

fn bad_request(message: &str, why: &str, fix: &str) -> ApiError {
	ApiError::new(400, message).why(why).fix(fix).link(LINK)
}

fn invalid_domain() -> ApiError {
	bad_request(
		INVALID_MESSAGE,
		"The domain name is invalid or could not be parsed.",
		"Provide a valid domain name (e.g. acme.com) without IP addresses or invalid characters.",
	)
}

/// `toRegistrableDomain`: the registered domain the age is measured for.
/// Also refuses what can't be a registered name (no dot, invalid
/// characters), which TS sent to RDAP anyway.
pub fn registrable_domain(raw: &str) -> ApiResult<String> {
	let cleaned = validate_domain(raw).map_err(|_| invalid_domain())?;
	let registrable = psl::registrable_domain(&cleaned).unwrap_or(cleaned);
	if !registrable.contains('.') || !psl::is_valid_hostname(&registrable) {
		return Err(invalid_domain());
	}
	Ok(registrable)
}

/// `checkDomainAge` for a trimmed, non-empty input.
pub async fn check_domain_age<L: AgeLookups>(lookups: &L, raw: &str) -> ApiResult<DomainAgeReport> {
	let started = Instant::now();
	let registrable = registrable_domain(raw)?;
	let (rdap, auth, ns) = tokio::join!(
		lookups.rdap(&registrable),
		lookups.auth(&registrable),
		lookups.ns(&registrable),
	);
	let hosts = if ns.is_empty() {
		rdap.nameservers.clone()
	} else {
		ns
	};
	let provider = detect_dns_provider(&hosts).map(|p| p.name);
	let kind = evaluate::classify_nameservers(&hosts);
	let email_setup = EmailSetup {
		spf: auth.as_ref().is_some_and(|a| a.spf.published),
		dmarc: auth.as_ref().is_some_and(|a| a.dmarc.published),
		dmarc_policy: auth
			.as_ref()
			.and_then(|a| a.dmarc.policy.clone())
			.filter(|p| !p.is_empty()),
		mx: auth.as_ref().is_some_and(|a| a.mx.published),
	};
	let response_time_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
	let now = Utc::now();
	Ok(evaluate::evaluate(EvaluateInput {
		domain: clean_domain_input(raw),
		registrable_domain: registrable,
		now,
		rdap,
		email_setup,
		nameservers: Nameservers {
			hosts,
			provider,
			kind,
		},
		response_time_ms,
		resolved_at: rdap::iso(now),
	}))
}

async fn run(state: &AppState, domain: Option<String>) -> ApiResult<Json<DomainAgeReport>> {
	let raw = domain.unwrap_or_default();
	let trimmed = js::trim(&raw).to_string();
	if trimmed.is_empty() {
		return Err(bad_request(
			"Domain parameter is required.",
			"Domain age and warmup checks require a registered domain name (e.g. stripe.com).",
			"Enter a domain or URL to inspect.",
		));
	}
	// Bad input is answered before any cache, budget or lookup.
	registrable_domain(&trimmed)?;
	let lookups = LiveLookups {
		dns: &state.dns,
		http: state.http,
	};
	let report = state
		.fanout
		.run(SPEC, &raw, || check_domain_age(&lookups, &trimmed))
		.await?;
	tracing::info!(
		domain = %report.registrable_domain,
		verdict = ?report.verdict,
		"Checked domain age"
	);
	Ok(Json(report))
}

fn domain(input: &Input, required: bool) -> ApiResult<Option<String>> {
	if required {
		input.required("domain", 1, 255).map(Some)
	} else {
		input.optional("domain", 1, 255)
	}
}

/// Domain age check
///
/// Inspects domain registration age via RDAP and combines it with SPF/DKIM/DMARC status to evaluate mailbox filter cold-domain risk.
#[utoipa::path(post, path = "/v1/domain-age", tag = "Tools",
	request_body = DomainAgeBody,
	responses(
		(status = 200, description = "Age, registry facts and sending guidance", body = DomainAgeReport),
		(status = 400, description = "Missing or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Invalid input", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "The global DNS budget is spent", body = ApiErrorBody),
	))]
pub async fn post(State(state): State<AppState>, body: Bytes) -> ApiResult<Json<DomainAgeReport>> {
	run(&state, domain(&request::body(&body)?, true)?).await
}

/// `GET /v1/domain-age` (hidden from the OpenAPI document, as in TS).
pub async fn get(
	State(state): State<AppState>,
	query: Result<Query<HashMap<String, String>>, QueryRejection>,
) -> ApiResult<Json<DomainAgeReport>> {
	run(&state, domain(&request::query(query)?, false)?).await
}

#[cfg(test)]
mod tests;
