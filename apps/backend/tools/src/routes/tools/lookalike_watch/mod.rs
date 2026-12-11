//! `lookalike-watch`: generate up to 65 permutations of a domain (TLD
//! swaps, affixes, typos, homoglyphs) and check which exist in public DNS
//! and can send mail. Port of `routes/tools/lookalike-watch`.
//!
//! Results are cached for an hour and a miss is charged 260 queries to the
//! global DNS budget ([`crate::fanout`]). At most 8 DNS queries of one
//! request are in flight, and a candidate whose NS lookup says NXDOMAIN is
//! not asked for A / MX / TXT (the name does not exist), which saves most
//! of the 260 queries.

pub mod candidates;
pub mod psl;

use std::{
	future::Future,
	time::{Duration, Instant},
};

use axum::{
	Json,
	body::Bytes,
	extract::{State, rejection::BytesRejection},
	http::Uri,
};
use reloop_dns::{DnsResolver, Lookup};
use reloop_service::{ApiError, ApiResult, error::ApiErrorBody};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use utoipa::ToSchema;

use self::candidates::{Candidate, Trick, generate, to_registrable_domain};
use super::temp_email_checker::js::{
	iso_now, join_all, js_trim, json_object, locale_compare, optional_string, query_map,
	required_string,
};
use crate::{
	config::limits::dns_cost::LOOKALIKE,
	fanout::{CacheShape, FanoutSpec},
	state::AppState,
};

const SPEC: FanoutSpec = FanoutSpec {
	tool: "lookalike-watch",
	ttl_seconds: 3600,
	dns_cost: LOOKALIKE,
	shape: CacheShape::StatusEnvelope,
};

/// Candidates scanned per request.
pub const MAX_CANDIDATES: usize = 65;
/// DNS queries of one request in flight at once.
pub const MAX_IN_FLIGHT: usize = 8;
const QUERY_DEADLINE: Duration = Duration::from_millis(1500);
const MAX_DOMAIN_LENGTH: usize = 255;
const LINK: &str = "https://reloop.sh/tools/lookalike-watch";

#[derive(Debug, Deserialize, ToSchema)]
pub struct LookalikeWatchBody {
	/// The primary domain name or URL to scan for phishing lookalikes.
	#[schema(min_length = 1, max_length = 255, example = "stripe.com")]
	pub domain: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LookalikeHit {
	pub name: String,
	pub unicode_name: Option<String>,
	pub trick: Trick,
	pub registered: bool,
	pub mail_capable: bool,
	pub mx: bool,
	pub spf: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LookalikeVerdict {
	MailTwins,
	ParkedTwins,
	ClearScan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LookalikeNextStep {
	pub title: String,
	pub body: String,
	pub href: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LookalikeWatchReport {
	pub domain: String,
	pub registrable_domain: String,
	pub resolved_at: String,
	pub response_time_ms: u64,
	pub verdict: LookalikeVerdict,
	pub headline: String,
	pub summary: String,
	pub disclaimer: String,
	pub scanned: usize,
	pub hits: Vec<LookalikeHit>,
	pub next_step: LookalikeNextStep,
}

const DISCLAIMER: &str = "This is a finite public-DNS scan of common permutations, not every possible lookalike on the internet or proof of an active attack.";

/// `evaluateLookalikes`.
pub fn evaluate(
	domain: &str,
	registrable_domain: &str,
	hits: Vec<LookalikeHit>,
	scanned: usize,
	response_time_ms: u64,
	resolved_at: String,
) -> LookalikeWatchReport {
	let mail_twins = hits.iter().filter(|h| h.mail_capable).count();
	let parked_twins = hits
		.iter()
		.filter(|h| !h.mail_capable && h.registered)
		.count();
	let mut sorted = hits;
	sorted.sort_by(|a, b| {
		b.mail_capable
			.cmp(&a.mail_capable)
			.then_with(|| locale_compare(&a.name, &b.name))
	});

	let step = |title: &str, body: String| LookalikeNextStep {
		title: title.into(),
		body,
		href: "/dashboard/signup".into(),
	};
	let (verdict, headline, summary, hits, next_step) = if mail_twins > 0 {
		(
			LookalikeVerdict::MailTwins,
			"Lookalikes can send mail that looks like you",
			format!(
				"{mail_twins} lookalike domain(s) have active MX or SPF records configured and can send mail. DMARC on {registrable_domain} cannot stop emails sent from these separate domains."
			),
			sorted,
			step(
				"Enforce DMARC & monitor lookalikes",
				format!(
					"Enforce p=reject on {registrable_domain} in Reloop so authentic mail is recognizable, and consider defensive registrations for critical service prefixes."
				),
			),
		)
	} else if parked_twins > 0 {
		(
			LookalikeVerdict::ParkedTwins,
			"Twins exist; none look set up to send",
			format!(
				"{parked_twins} lookalike domain(s) are registered with active DNS, but none currently publish MX or SPF mail records."
			),
			sorted,
			step(
				"Lock down your primary sending domain",
				format!(
					"Keep your authentic domain {registrable_domain} locked with SPF, DKIM, and DMARC in Reloop to protect your brand reputation."
				),
			),
		)
	} else {
		(
			LookalikeVerdict::ClearScan,
			"No common lookalikes in this scan",
			format!(
				"None of the {scanned} generated lookalike permutations resolved active DNS or mail records. This scan covered top alternative TLDs, common typos, hyphens, and homoglyphs."
			),
			Vec::new(),
			step(
				"Maintain 100% email authentication",
				format!(
					"Ensure {registrable_domain} is fully authenticated in Reloop so mailbox providers always verify your legitimate outbound mail."
				),
			),
		)
	};

	LookalikeWatchReport {
		domain: domain.to_string(),
		registrable_domain: registrable_domain.to_string(),
		resolved_at,
		response_time_ms,
		verdict,
		headline: headline.to_string(),
		summary,
		disclaimer: DISCLAIMER.to_string(),
		scanned,
		hits,
		next_step,
	}
}

/// One DNS question about a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
	Ns,
	A,
	Mx,
	Spf,
}

/// What DNS said: records found, nothing (or unknown), or no such name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
	Found,
	Nothing,
	NxDomain,
}

pub trait ProbeDns: Send + Sync {
	fn ask(&self, name: &str, question: Question) -> impl Future<Output = Answer> + Send;
}

fn answer<T>(lookup: &Lookup<T>, found: impl Fn(&[T]) -> bool) -> Answer {
	match lookup {
		Lookup::NxDomain => Answer::NxDomain,
		lookup if found(lookup.as_slice()) => Answer::Found,
		_ => Answer::Nothing,
	}
}

impl ProbeDns for DnsResolver {
	async fn ask(&self, name: &str, question: Question) -> Answer {
		let dns = self.with_deadline(QUERY_DEADLINE);
		let any = |records: &[_]| !records.is_empty();
		match question {
			Question::Ns => answer(&dns.ns(name).await, any),
			// Private addresses are dropped by the resolver.
			Question::A => answer(&dns.a(name).await, |r| !r.is_empty()),
			Question::Mx => answer(&dns.mx(name).await, |r| !r.is_empty()),
			Question::Spf => answer(&dns.txt(name).await, |records: &[String]| {
				records.iter().any(|record| record.starts_with("v=spf1"))
			}),
		}
	}
}

/// `probeSingleCandidate`, with every query holding one of `slots`.
async fn probe<D: ProbeDns>(
	dns: &D,
	slots: &Semaphore,
	candidate: Candidate,
) -> Option<LookalikeHit> {
	let name = candidate.name.as_str();
	let ask = |question| async move {
		let _slot = slots.acquire().await.ok()?;
		Some(dns.ask(name, question).await)
	};
	let ns = ask(Question::Ns).await?;
	if ns == Answer::NxDomain {
		return None;
	}
	let (a, mx, spf) = tokio::join!(ask(Question::A), ask(Question::Mx), ask(Question::Spf));
	let found = |answer: Option<Answer>| answer == Some(Answer::Found);
	let (has_ns, has_a, has_mx, has_spf) = (ns == Answer::Found, found(a), found(mx), found(spf));
	if !(has_ns || has_a || has_mx || has_spf) {
		return None;
	}
	Some(LookalikeHit {
		registered: true,
		mail_capable: has_mx || has_spf,
		mx: has_mx,
		spf: has_spf,
		name: candidate.name,
		unicode_name: candidate.unicode_name,
		trick: candidate.trick,
	})
}

/// `runLookalikeWatch` for an input that passed [`to_registrable_domain`].
pub async fn scan<D: ProbeDns>(
	dns: &D,
	cleaned: &str,
	registrable_domain: &str,
) -> LookalikeWatchReport {
	let start = Instant::now();
	let candidates = generate(registrable_domain, MAX_CANDIDATES);
	let scanned = candidates.len();
	let slots = Semaphore::new(MAX_IN_FLIGHT);
	let hits: Vec<LookalikeHit> = join_all(
		candidates
			.into_iter()
			.map(|candidate| probe(dns, &slots, candidate))
			.collect(),
	)
	.await
	.into_iter()
	.flatten()
	.collect();
	evaluate(
		cleaned,
		registrable_domain,
		hits,
		scanned,
		start.elapsed().as_millis() as u64,
		iso_now(),
	)
}

fn domain_required() -> ApiError {
	ApiError::new(400, "Domain parameter is required.")
		.why("Lookalike domain scans require a target domain name (e.g. acme.com).")
		.fix("Provide a root domain or URL to inspect for lookalikes.")
		.link(LINK)
}

fn invalid_domain(message: &str) -> ApiError {
	ApiError::new(400, message)
		.why("The domain name is invalid or could not be parsed.")
		.fix(
			"Provide a valid domain name (e.g. stripe.com) without IP addresses or invalid characters.",
		)
		.link(LINK)
}

/// Validates without DNS, cache or budget, then serves from the cache or a
/// new scan.
async fn run(state: &AppState, raw: &str) -> ApiResult<Json<LookalikeWatchReport>> {
	if js_trim(raw).is_empty() {
		return Err(domain_required());
	}
	let (registrable, cleaned) = to_registrable_domain(raw).map_err(invalid_domain)?;
	let dns = state.dns.clone();
	let report = state
		.fanout
		.run(SPEC, raw, || async move {
			Ok(scan(&dns, &cleaned, &registrable).await)
		})
		.await?;
	tracing::info!(
		domain = %report.registrable_domain,
		verdict = ?report.verdict,
		hits = report.hits.len(),
		"Scanned lookalikes"
	);
	Ok(Json(report))
}

/// Lookalike watch
///
/// Generates bounded candidate permutations (TLDs, typos, affixes, homoglyphs) and scans public DNS to detect registered lookalike domains that can send email.
#[utoipa::path(post, path = "/v1/lookalike-watch", tag = "Tools",
	request_body = LookalikeWatchBody,
	responses(
		(status = 200, description = "Scan report", body = LookalikeWatchReport),
		(status = 400, description = "Missing or invalid domain", body = ApiErrorBody),
		(status = 422, description = "Invalid request", body = ApiErrorBody),
		(status = 429, description = "Too many requests", body = ApiErrorBody),
		(status = 503, description = "The DNS budget is spent", body = ApiErrorBody),
	))]
pub async fn post(
	State(state): State<AppState>,
	body: Result<Bytes, BytesRejection>,
) -> ApiResult<Json<LookalikeWatchReport>> {
	let body = json_object(body)?;
	let domain = required_string(body.get("domain"), "body", "domain", 1, MAX_DOMAIN_LENGTH)?;
	run(&state, &domain).await
}

/// `GET /v1/lookalike-watch` (hidden from the OpenAPI document, as in TS).
pub async fn get(State(state): State<AppState>, uri: Uri) -> ApiResult<Json<LookalikeWatchReport>> {
	let query = query_map(&uri)?;
	let value = query
		.get("domain")
		.map(|v| serde_json::Value::String(v.clone()));
	let domain = optional_string(value.as_ref(), "query", "domain", 1, MAX_DOMAIN_LENGTH)?;
	run(&state, domain.as_deref().unwrap_or_default()).await
}

#[cfg(test)]
mod tests;
