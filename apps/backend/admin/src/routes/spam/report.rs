//! Builds spam-risk reports (`loadRiskFacts` + `toReport`): batch-loads the
//! facts [`crate::spam_risk::score_org_risk`] needs for a set of
//! organizations, then scores each.

use std::collections::HashMap;

use chrono::{Duration, NaiveDateTime};
use sqlx::PgPool;

use super::{
	db::{self, OrgRow},
	domain_risk,
	models::{DomainReport, SpamRiskReport, SpamStats},
};
use crate::spam_risk::{DomainSignals, OrgRiskFacts, score_org_risk};

/// One report per organization, in `orgs` order.
pub async fn build_reports(
	pool: &PgPool,
	orgs: Vec<OrgRow>,
	now: NaiveDateTime,
) -> sqlx::Result<Vec<SpamRiskReport>> {
	if orgs.is_empty() {
		return Ok(Vec::new());
	}
	let ids: Vec<String> = orgs.iter().map(|o| o.id.clone()).collect();
	let since_7d = now - Duration::days(7);
	let since_24h = now - Duration::days(1);

	let (sends, blocks, domains) = tokio::try_join!(
		db::send_stats(pool, &ids, since_7d, since_24h),
		db::block_stats(pool, &ids, now),
		db::domains(pool, &ids),
	)?;
	let mut sends: HashMap<String, db::SendStats> = sends
		.into_iter()
		.map(|s| (s.organization_id.clone(), s))
		.collect();
	let mut blocks: HashMap<String, db::BlockStats> = blocks
		.into_iter()
		.map(|b| (b.organization_id.clone(), b))
		.collect();
	let mut domains_by_org: HashMap<String, Vec<db::DomainRow>> = HashMap::new();
	for domain in domains {
		domains_by_org
			.entry(domain.organization_id.clone())
			.or_default()
			.push(domain);
	}

	Ok(orgs
		.into_iter()
		.map(|org| {
			let send = sends.remove(&org.id);
			let block = blocks.remove(&org.id);
			let domains = domains_by_org.remove(&org.id).unwrap_or_default();
			build_report(org, send, block, domains, now, since_24h)
		})
		.collect())
}

fn build_report(
	org: OrgRow,
	send: Option<db::SendStats>,
	block: Option<db::BlockStats>,
	domains: Vec<db::DomainRow>,
	now: NaiveDateTime,
	since_24h: NaiveDateTime,
) -> SpamRiskReport {
	let domain_reports: Vec<DomainReport> = domains
		.iter()
		.map(|d| DomainReport {
			domain: d.domain.clone(),
			status: d.status.clone(),
			registered_at: d.registered_at,
			signals: domain_risk::score_domain_risk(
				&d.domain,
				d.registered_at,
				now,
				domain_risk::is_disposable,
			),
		})
		.collect();
	let (total_blocks, active_blocks) = block.map_or((0, 0), |b| (b.total, b.active));
	let facts = OrgRiskFacts {
		created_at: org.created_at,
		is_suspect: org.is_suspect,
		sent_7d: send.as_ref().map_or(0, |s| s.sent),
		bounced_7d: send.as_ref().map_or(0, |s| s.bounced),
		complaints_7d: send.as_ref().map_or(0, |s| s.complaints),
		sent_24h: send.as_ref().map_or(0, |s| s.sent_24h),
		active_sending_block: active_blocks > 0,
		past_sending_blocks: (total_blocks - active_blocks).max(0),
		domains_added_24h: domains.iter().filter(|d| d.created_at >= since_24h).count() as i64,
		domains: domain_reports
			.iter()
			.map(|d| DomainSignals {
				domain: d.domain.clone(),
				signals: d.signals.clone(),
			})
			.collect(),
	};
	let risk = score_org_risk(&facts, now);
	let rate = |n: i64| {
		if facts.sent_7d > 0 {
			n as f64 / facts.sent_7d as f64
		} else {
			0.0
		}
	};
	SpamRiskReport {
		organization_id: org.id,
		name: org.name,
		slug: org.slug,
		status: org.status,
		is_suspect: org.is_suspect,
		created_at: org.created_at,
		score: risk.score,
		level: risk.level,
		signals: risk.signals,
		stats: SpamStats {
			sent_7d: facts.sent_7d,
			bounced_7d: facts.bounced_7d,
			complaints_7d: facts.complaints_7d,
			sent_24h: facts.sent_24h,
			bounce_rate: rate(facts.bounced_7d),
			complaint_rate: rate(facts.complaints_7d),
			active_sending_block: facts.active_sending_block,
			past_sending_blocks: facts.past_sending_blocks,
		},
		domains: domain_reports,
	}
}
