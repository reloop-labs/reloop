//! Per-domain delivery reputation from Kumo bounce and complaint records.
//!
//! On each bounce / complaint record from Kumo:
//!  1. Resolve org + sending domain from the record's `email_log` row. A
//!     record whose `X-Org-ID` / `X-Domain-ID` contradict the row is skipped:
//!     those headers travel with the message and could be forged to pause
//!     another organization's domain.
//!  2. Skip if an active block already covers the domain.
//!  3. Count the domain's last-24h sends / bounces / complaints.
//!  4. Blocked → insert `org_sending_block`, flag the org as suspect, publish
//!     `abuse.suspected` (high, blocked) and a level-4 `reputation.notice`.
//!     Warned → publish `abuse.suspected` (medium, allowed) and a level 1–3
//!     `reputation.notice`, each level at most once per 24h per domain.
//!
//! # Concurrency
//!
//! TS handled one record at a time per process. Here a burst of bounces for
//! one domain is handled concurrently, so two handlers could both find no
//! active block and both pause the domain: two blocks (and the next pause
//! escalating to 7 days instead of 24 hours), two pause emails. The pause is
//! therefore decided under a per-domain advisory lock, re-checking for an
//! active block inside it. Warning notices were already serialized by an
//! advisory lock in TS.

pub mod rules;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use reloop_service::bus::events;

use self::rules::{Counts, PAUSED_NOTICE_LEVEL, Reason, THRESHOLDS, Thresholds, Verdict};
use super::{IngestContext, kumomta_event::KumomtaEvent};
use crate::js::{iso_utc, now_ms, present_str, to_fixed, truthy_str};

pub const QUEUE: &str = "logs-reputation-worker";

/// Prefix of the suspect reason written when a domain is paused; the
/// clear-reputation-suspects cron matches it.
pub const AUTO_REPUTATION_REASON_PREFIX: &str = "Sending paused for ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
	Bounced,
	Complaint,
}

impl Signal {
	fn as_str(self) -> &'static str {
		match self {
			Self::Bounced => "bounced",
			Self::Complaint => "complaint",
		}
	}
}

/// `classifySignal`: only bounce / complaint records affect reputation.
pub fn classify_signal(event: &KumomtaEvent) -> Option<Signal> {
	match event.kind()? {
		"Bounce" | "AdminBounce" | "OOB" | "Expiration" => Some(Signal::Bounced),
		"Feedback" => Some(Signal::Complaint),
		"TransientFailure" if event.is_over_quota_for_reputation() => Some(Signal::Bounced),
		_ => None,
	}
}

/// The email a record is about, and who sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct OrgContext {
	pub organization_id: String,
	pub domain_id: String,
	pub email_log_id: String,
}

/// The record's `email_log` row: by `X-Email-Log-ID` (headers, else meta),
/// else by Kumo's id as `provider_message_id`. `None` without one. Unlike
/// TS, `X-Org-ID` / `X-Domain-ID` alone are never trusted; the caller
/// checks them against the row.
async fn resolve_org_context(
	db: &PgPool,
	event: &KumomtaEvent,
) -> anyhow::Result<Option<OrgContext>> {
	let header_id = truthy_str(event.header("X-Email-Log-ID"))
		.or_else(|| truthy_str(event.meta("X-Email-Log-ID")));
	let row: Option<(String, String, String)> = match (header_id, truthy_str(event.get("id"))) {
		(Some(email_log_id), _) => {
			sqlx::query_as("SELECT id, organization_id, domain_id FROM email_log WHERE id = $1")
				.bind(email_log_id)
				.fetch_optional(db)
				.await?
		}
		(None, Some(kumo_id)) => {
			sqlx::query_as(
				"SELECT id, organization_id, domain_id FROM email_log
				 WHERE provider_message_id = $1 LIMIT 1",
			)
			.bind(kumo_id)
			.fetch_optional(db)
			.await?
		}
		(None, None) => None,
	};
	Ok(
		row.map(|(email_log_id, organization_id, domain_id)| OrgContext {
			organization_id,
			domain_id,
			email_log_id,
		}),
	)
}

/// `windowCounts`: the domain's emails created in the last 24h.
async fn window_counts(
	db: &PgPool,
	organization_id: &str,
	domain_id: &str,
) -> anyhow::Result<Counts> {
	let since = now_ms() - Duration::hours(24);
	let (sent, bounced, complaint): (i64, i64, i64) = sqlx::query_as(
		"SELECT
			count(*) FILTER (WHERE status != 'pending'),
			count(*) FILTER (WHERE status = 'bounced'),
			count(*) FILTER (WHERE status = 'spam')
		 FROM email_log
		 WHERE organization_id = $1 AND domain_id = $2 AND created_at >= $3",
	)
	.bind(organization_id)
	.bind(domain_id)
	.bind(since.naive_utc())
	.fetch_one(db)
	.await?;
	Ok(Counts {
		sent,
		bounced,
		complaint,
	})
}

/// `findDomainSendingBlock`: an unreleased, unexpired block for the domain
/// or (legacy) the whole org.
async fn has_active_block<'e, E>(
	db: E,
	organization_id: &str,
	domain_id: &str,
) -> anyhow::Result<bool>
where
	E: sqlx::PgExecutor<'e>,
{
	Ok(sqlx::query_scalar(
		"SELECT EXISTS (
			SELECT 1 FROM org_sending_block
			WHERE organization_id = $1
			  AND (domain_id = $2 OR domain_id IS NULL)
			  AND released_at IS NULL
			  AND expires_at > $3
		)",
	)
	.bind(organization_id)
	.bind(domain_id)
	.bind(now_ms().naive_utc())
	.fetch_one(db)
	.await?)
}

fn pct(rate: f64) -> String {
	format!("{}%", to_fixed(rate * 100.0, 2))
}

pub fn summary(domain_name: &str, counts: Counts, verdict: &Verdict) -> String {
	format!(
		"{domain_name}: {} sent / 24h, {} bounced ({}), {} complaints ({})",
		counts.sent,
		counts.bounced,
		pct(verdict.bounce_rate),
		counts.complaint,
		pct(verdict.complaint_rate)
	)
}

/// `AbuseSuspectedPayload`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AbuseSuspectedPayload {
	pub organization_id: String,
	pub email_log_id: Option<String>,
	pub from_email: String,
	pub subject: String,
	pub recipient_count: u32,
	pub severity: &'static str,
	pub reasons: Vec<String>,
	pub action: &'static str,
	pub timestamp: String,
}

/// `ReputationNoticePayload`.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReputationNoticePayload {
	pub notice_id: String,
	pub organization_id: String,
	pub domain_id: String,
	pub domain: String,
	pub level: i16,
	pub reason: &'static str,
	pub window: &'static str,
	pub sent: i64,
	pub bounced: i64,
	pub complaint: i64,
	pub bounce_rate: f64,
	pub complaint_rate: f64,
	pub bounce_block_rate: f64,
	pub complaint_block_rate: f64,
	pub paused_until: Option<String>,
}

#[derive(Clone, Copy)]
struct Scope<'a> {
	organization_id: &'a str,
	domain_id: &'a str,
	domain_name: &'a str,
}

#[allow(clippy::too_many_arguments)]
fn notice_payload(
	notice_id: String,
	scope: &Scope<'_>,
	level: i16,
	reason: Reason,
	counts: Counts,
	verdict: &Verdict,
	thresholds: &Thresholds,
	paused_until: Option<DateTime<Utc>>,
) -> ReputationNoticePayload {
	ReputationNoticePayload {
		notice_id,
		organization_id: scope.organization_id.to_string(),
		domain_id: scope.domain_id.to_string(),
		domain: scope.domain_name.to_string(),
		level,
		reason: reason.as_str(),
		window: "24h",
		sent: counts.sent,
		bounced: counts.bounced,
		complaint: counts.complaint,
		bounce_rate: verdict.bounce_rate,
		complaint_rate: verdict.complaint_rate,
		bounce_block_rate: thresholds.bounce_block_rate,
		complaint_block_rate: thresholds.complaint_block_rate,
		paused_until: paused_until.map(iso_utc),
	}
}

/// Inserts an `org_reputation_notice` row and returns its id.
async fn insert_notice<'e, E>(
	db: E,
	scope: &Scope<'_>,
	level: i16,
	reason: Reason,
	counts: Counts,
	verdict: &Verdict,
) -> anyhow::Result<String>
where
	E: sqlx::PgExecutor<'e>,
{
	Ok(sqlx::query_scalar(
		"INSERT INTO org_reputation_notice (
			id, organization_id, domain_id, level, reason, sent_count,
			bounced_count, complaint_count, bounce_rate, complaint_rate
		) VALUES ($1, $2, $3, $4, $5::sending_block_reason, $6, $7, $8, $9, $10)
		RETURNING id",
	)
	.bind(format!("rpn_{}", cuid2::create_id()))
	.bind(scope.organization_id)
	.bind(scope.domain_id)
	.bind(level)
	.bind(reason.as_str())
	.bind(counts.sent)
	.bind(counts.bounced)
	.bind(counts.complaint)
	.bind(verdict.bounce_rate)
	.bind(verdict.complaint_rate)
	.fetch_one(db)
	.await?)
}

/// `claimWarningNotice`: records a warning unless one at this level or higher
/// (but below the pause level) already went out for the domain in the repeat
/// window. The advisory lock serializes a burst so only one email goes out
/// per level.
async fn claim_warning_notice(
	db: &PgPool,
	scope: &Scope<'_>,
	level: i16,
	reason: Reason,
	counts: Counts,
	verdict: &Verdict,
) -> anyhow::Result<Option<String>> {
	let mut tx = db.begin().await?;
	sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
		.bind(format!("{}:reputation_notice", scope.domain_id))
		.execute(&mut *tx)
		.await?;
	let since = now_ms() - Duration::seconds(rules::NOTICE_REPEAT_SECONDS);
	let recent: Option<String> = sqlx::query_scalar(
		"SELECT id FROM org_reputation_notice
		 WHERE organization_id = $1 AND domain_id = $2 AND created_at >= $3
		   AND level >= $4
		   -- The pause email doesn't silence warnings after the pause lifts.
		   AND level <= 3
		 LIMIT 1",
	)
	.bind(scope.organization_id)
	.bind(scope.domain_id)
	.bind(since.naive_utc())
	.bind(level)
	.fetch_optional(&mut *tx)
	.await?;
	if recent.is_some() {
		tx.commit().await?;
		return Ok(None);
	}
	let id = insert_notice(&mut *tx, scope, level, reason, counts, verdict).await?;
	tx.commit().await?;
	Ok(Some(id))
}

pub async fn handle(ctx: &IngestContext, event: KumomtaEvent) -> anyhow::Result<()> {
	if let Err(error) = process(ctx, &event, &THRESHOLDS).await {
		tracing::error!(
			error = format!("{error:#}"),
			kumomta_id = ?event.get("id"),
			r#type = ?event.get("type"),
			"[reputation] Failed to process signal event"
		);
	}
	Ok(())
}

/// What one record did; returned for tests.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
	NotASignal,
	Unresolved,
	/// `X-Org-ID` / `X-Domain-ID` contradict the email's row.
	Mismatched,
	AlreadyPaused,
	Healthy,
	Warned {
		notice_level: i16,
		notice_id: Option<String>,
	},
	Paused {
		block_id: String,
		ttl_seconds: i64,
	},
}

pub async fn process(
	ctx: &IngestContext,
	event: &KumomtaEvent,
	thresholds: &Thresholds,
) -> anyhow::Result<Outcome> {
	let db = &ctx.db;
	let Some(signal) = classify_signal(event) else {
		return Ok(Outcome::NotASignal);
	};
	let Some(context) = resolve_org_context(db, event).await? else {
		tracing::warn!(
			kumomta_id = ?event.get("id"),
			r#type = ?event.get("type"),
			"[reputation] Cannot resolve the email of a signal event — skipping"
		);
		return Ok(Outcome::Unresolved);
	};
	let (organization_id, domain_id) = (&context.organization_id, &context.domain_id);
	if !event.claims_match(organization_id, domain_id) {
		tracing::warn!(
			kumomta_id = ?event.get("id"),
			email_log_id = context.email_log_id,
			organization_id,
			"[reputation] X-Org-ID / X-Domain-ID of a signal event do not match its email — skipping"
		);
		return Ok(Outcome::Mismatched);
	}
	if has_active_block(db, organization_id, domain_id).await? {
		return Ok(Outcome::AlreadyPaused);
	}
	let counts = window_counts(db, organization_id, domain_id).await?;
	let verdict = rules::evaluate(counts, thresholds);
	if !verdict.warned && !verdict.blocked {
		return Ok(Outcome::Healthy);
	}

	let domain_name: Option<String> = sqlx::query_scalar("SELECT domain FROM domain WHERE id = $1")
		.bind(domain_id)
		.fetch_optional(db)
		.await?;
	let domain_name = domain_name.unwrap_or_else(|| domain_id.to_string());
	let signal = Signalled {
		ctx,
		event,
		kind: signal,
		email_log_id: Some(&context.email_log_id),
		scope: Scope {
			organization_id,
			domain_id,
			domain_name: &domain_name,
		},
		counts,
		summary: summary(&domain_name, counts, &verdict),
		verdict,
		thresholds,
	};
	if verdict.blocked {
		signal.pause().await
	} else {
		signal.warn().await
	}
}

/// A bounce or complaint that put its domain over a warn or block rate.
struct Signalled<'a> {
	ctx: &'a IngestContext,
	event: &'a KumomtaEvent,
	kind: Signal,
	email_log_id: Option<&'a str>,
	scope: Scope<'a>,
	counts: Counts,
	verdict: Verdict,
	summary: String,
	thresholds: &'a Thresholds,
}

impl Signalled<'_> {
	fn reason(&self) -> Reason {
		self.verdict.reason.unwrap_or(Reason::BounceRate)
	}

	/// `reason` as TS interpolated it (`null` when absent).
	fn reason_text(&self) -> &'static str {
		self.verdict.reason.map_or("null", Reason::as_str)
	}

	fn abuse_payload(
		&self,
		severity: &'static str,
		reasons: Vec<String>,
		action: &'static str,
	) -> AbuseSuspectedPayload {
		AbuseSuspectedPayload {
			organization_id: self.scope.organization_id.to_string(),
			email_log_id: self.email_log_id.map(str::to_string),
			from_email: present_str(self.event.get("sender"))
				.unwrap_or_default()
				.to_string(),
			subject: present_str(self.event.header("Subject"))
				.unwrap_or_default()
				.to_string(),
			recipient_count: 1,
			severity,
			reasons,
			action,
			timestamp: iso_utc(now_ms()),
		}
	}

	fn notice(
		&self,
		notice_id: String,
		level: i16,
		paused_until: Option<DateTime<Utc>>,
	) -> ReputationNoticePayload {
		notice_payload(
			notice_id,
			&self.scope,
			level,
			self.reason(),
			self.counts,
			&self.verdict,
			self.thresholds,
			paused_until,
		)
	}

	/// Over a warn rate: `abuse.suspected` (medium), then a level 1–3
	/// `reputation.notice`, each level at most once per window.
	async fn warn(&self) -> anyhow::Result<Outcome> {
		let Scope {
			organization_id,
			domain_id,
			domain_name,
		} = self.scope;
		let payload = self.abuse_payload(
			"medium",
			vec![
				format!("reputation_warning:{}", self.reason_text()),
				format!("window_24h:{}", self.summary),
			],
			"allowed",
		);
		let _ = self
			.ctx
			.bus
			.publish(events::ABUSE_SUSPECTED, &payload)
			.await;
		tracing::warn!(
			organization_id,
			"[reputation] Warning for org {organization_id}: {}",
			self.summary
		);

		let level = rules::notice_level(self.counts, self.thresholds);
		let notice_id = match level {
			0 => None,
			level => {
				claim_warning_notice(
					&self.ctx.db,
					&self.scope,
					level,
					self.reason(),
					self.counts,
					&self.verdict,
				)
				.await?
			}
		};
		// None: no notice due, or this level was already sent in the window.
		let Some(notice_id) = notice_id else {
			return Ok(Outcome::Warned {
				notice_level: level,
				notice_id: None,
			});
		};
		// Not caught in TS: a failed publish fails the handler.
		self.ctx
			.bus
			.publish(
				events::REPUTATION_NOTICE,
				&self.notice(notice_id.clone(), level, None),
			)
			.await?;
		tracing::info!(
			organization_id,
			domain_id,
			level,
			"[reputation] Sent level {level} warning to org {organization_id} for {domain_name}"
		);
		Ok(Outcome::Warned {
			notice_level: level,
			notice_id: Some(notice_id),
		})
	}

	/// Over a block rate: pauses the domain (once, under a per-domain lock),
	/// flags the org, publishes `abuse.suspected` (high) and the level-4
	/// `reputation.notice`.
	async fn pause(&self) -> anyhow::Result<Outcome> {
		let Some((block_id, ttl_seconds, expires_at)) = self.insert_block().await? else {
			return Ok(Outcome::AlreadyPaused);
		};
		self.flag_org(expires_at).await;

		let payload = self.abuse_payload(
			"high",
			vec![
				format!("reputation_block:{}", self.reason_text()),
				format!("window_24h:{}", self.summary),
				format!("cooldown:{ttl_seconds}s"),
			],
			"blocked",
		);
		let _ = self
			.ctx
			.bus
			.publish(events::ABUSE_SUSPECTED, &payload)
			.await;

		let notify = async {
			let notice_id = insert_notice(
				&self.ctx.db,
				&self.scope,
				PAUSED_NOTICE_LEVEL,
				self.reason(),
				self.counts,
				&self.verdict,
			)
			.await?;
			let notice = self.notice(notice_id, PAUSED_NOTICE_LEVEL, Some(expires_at));
			self.ctx
				.bus
				.publish(events::REPUTATION_NOTICE, &notice)
				.await
		};
		if let Err(error) = notify.await {
			tracing::error!(
				organization_id = self.scope.organization_id,
				error = format!("{error:#}"),
				"[reputation] Failed to notify org of sending pause"
			);
		}

		let Scope {
			organization_id,
			domain_id,
			domain_name,
		} = self.scope;
		let reason = self.reason_text();
		tracing::warn!(
			organization_id,
			domain_id,
			reason,
			"[reputation] Sending paused for {domain_name} (org {organization_id}) ({reason}, cooldown {ttl_seconds}s): {}",
			self.summary
		);
		Ok(Outcome::Paused {
			block_id,
			ttl_seconds,
		})
	}

	/// Inserts the `org_sending_block` with an escalating cooldown from the
	/// domain's history, under a per-domain lock so a burst pauses it once.
	/// `None` when another handler paused it first.
	async fn insert_block(&self) -> anyhow::Result<Option<(String, i64, DateTime<Utc>)>> {
		let Scope {
			organization_id,
			domain_id,
			..
		} = self.scope;
		let mut tx = self.ctx.db.begin().await?;
		sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
			.bind(format!("{domain_id}:reputation_block"))
			.execute(&mut *tx)
			.await?;
		if has_active_block(&mut *tx, organization_id, domain_id).await? {
			tx.commit().await?;
			return Ok(None);
		}
		let prior: i64 =
			sqlx::query_scalar("SELECT count(*) FROM org_sending_block WHERE domain_id = $1")
				.bind(domain_id)
				.fetch_one(&mut *tx)
				.await?;
		let ttl_seconds = rules::block_ttl_seconds(prior);
		let now = now_ms();
		let expires_at = now + Duration::seconds(ttl_seconds);
		let mut metadata = Map::new();
		metadata.insert("triggerSignal".into(), json!(self.kind.as_str()));
		// `triggerRecipient: event.recipient` is dropped by JSON when undefined.
		if let Some(recipient) = self.event.get("recipient") {
			metadata.insert("triggerRecipient".into(), recipient.clone());
		}
		metadata.insert("priorBlocks".into(), json!(prior));
		let block_id: String = sqlx::query_scalar(
			"INSERT INTO org_sending_block (
				id, organization_id, domain_id, reason, \"window\", sent_count,
				bounced_count, complaint_count, bounce_rate, complaint_rate,
				expires_at, notified_at, metadata
			) VALUES (
				$1, $2, $3, $4::sending_block_reason, '24h', $5, $6, $7, $8, $9, $10,
				$11, $12
			) RETURNING id",
		)
		.bind(format!("blk_{}", cuid2::create_id()))
		.bind(organization_id)
		.bind(domain_id)
		.bind(self.reason().as_str())
		.bind(self.counts.sent)
		.bind(self.counts.bounced)
		.bind(self.counts.complaint)
		.bind(self.verdict.bounce_rate)
		.bind(self.verdict.complaint_rate)
		.bind(expires_at.naive_utc())
		.bind(now.naive_utc())
		.bind(Value::Object(metadata))
		.fetch_one(&mut *tx)
		.await?;
		tx.commit().await?;
		Ok(Some((block_id, ttl_seconds, expires_at)))
	}

	/// Flags the org so the admin suspects UI surfaces it; the
	/// clear-reputation-suspects cron clears it once no pause is active.
	/// Best effort, as in TS.
	async fn flag_org(&self, expires_at: DateTime<Utc>) {
		let flagged_at = now_ms().naive_utc();
		let flag = sqlx::query(
			"UPDATE organization SET
				is_suspect = true, suspect_reason = $2, suspect_severity = 'high',
				suspect_category = 'reputation', suspect_updated_at = $3, updated_at = $3
			 WHERE id = $1",
		)
		.bind(self.scope.organization_id)
		.bind(format!(
			"{AUTO_REPUTATION_REASON_PREFIX}{}: {} over threshold ({}). Cooldown until {}",
			self.scope.domain_name,
			self.reason_text(),
			self.summary,
			iso_utc(expires_at)
		))
		.bind(flagged_at)
		.execute(&self.ctx.db)
		.await;
		if let Err(error) = flag {
			tracing::warn!(
				organization_id = self.scope.organization_id,
				error = %error,
				"[reputation] Failed to flag org as suspect"
			);
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn event(value: Value) -> KumomtaEvent {
		KumomtaEvent(value)
	}

	#[test]
	fn classifies_only_bounce_and_complaint_signals() {
		for kind in ["Bounce", "AdminBounce", "OOB", "Expiration"] {
			assert_eq!(
				classify_signal(&event(json!({ "type": kind }))),
				Some(Signal::Bounced)
			);
		}
		assert_eq!(
			classify_signal(&event(json!({ "type": "Feedback" }))),
			Some(Signal::Complaint)
		);
		for kind in [
			"Reception",
			"Delivery",
			"Rejection",
			"TransientFailure",
			"New",
		] {
			assert_eq!(classify_signal(&event(json!({ "type": kind }))), None);
		}
		assert_eq!(
			classify_signal(&event(
				json!({ "type": "TransientFailure", "response": { "content": "Over Quota" } })
			)),
			Some(Signal::Bounced)
		);
		// Not in the reputation subscriber's shorter list.
		assert_eq!(
			classify_signal(&event(
				json!({ "type": "TransientFailure", "response": { "content": "insufficient storage" } })
			)),
			None
		);
		assert_eq!(classify_signal(&event(json!({}))), None);
	}

	#[test]
	fn summary_text() {
		let counts = Counts {
			sent: 1000,
			bounced: 45,
			complaint: 1,
		};
		let verdict = rules::evaluate(counts, &Thresholds::DEFAULT);
		assert_eq!(
			summary("example.com", counts, &verdict),
			"example.com: 1000 sent / 24h, 45 bounced (4.50%), 1 complaints (0.10%)"
		);
	}

	#[test]
	fn payload_shapes_match_ts() {
		let scope = Scope {
			organization_id: "org",
			domain_id: "dom",
			domain_name: "example.com",
		};
		let counts = Counts {
			sent: 100,
			bounced: 5,
			complaint: 0,
		};
		let verdict = rules::evaluate(counts, &Thresholds::DEFAULT);
		let at = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
		let payload = notice_payload(
			"rpn_1".into(),
			&scope,
			4,
			Reason::BounceRate,
			counts,
			&verdict,
			&Thresholds::DEFAULT,
			Some(at),
		);
		assert_eq!(
			serde_json::to_value(payload).unwrap(),
			json!({
				"noticeId": "rpn_1", "organizationId": "org", "domainId": "dom",
				"domain": "example.com", "level": 4, "reason": "bounce_rate", "window": "24h",
				"sent": 100, "bounced": 5, "complaint": 0, "bounceRate": 0.05,
				"complaintRate": 0.0, "bounceBlockRate": 0.05, "complaintBlockRate": 0.003,
				"pausedUntil": "2023-11-14T22:13:20.000Z",
			})
		);
		let abuse = AbuseSuspectedPayload {
			organization_id: "org".into(),
			email_log_id: None,
			from_email: String::new(),
			subject: String::new(),
			recipient_count: 1,
			severity: "high",
			reasons: vec!["a".into()],
			action: "blocked",
			timestamp: "t".into(),
		};
		assert_eq!(
			serde_json::to_value(abuse).unwrap(),
			json!({
				"organizationId": "org", "emailLogId": null, "fromEmail": "", "subject": "",
				"recipientCount": 1, "severity": "high", "reasons": ["a"], "action": "blocked",
				"timestamp": "t",
			})
		);
	}
}
