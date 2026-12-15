//! The egress decision of `/dkim-key` (group `sending_ips`): `resolveEgress`
//! in `routes/kumomta/dkim-key/dkim-key.controllers.ts` on top of
//! `resolveOrgEgress` (`@reloop/db/sending-ip`). Never fails the send: any
//! error routes the message through the shared pool. Keep these types and
//! the signature of [`resolve_egress`]; the `mta` group calls it.

use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::PgPool;

use super::{
	db,
	mailbox_provider::{MailboxProvider, classify_mailbox_provider},
	warmup::{self, EgressAssignment, EgressReason, Pool},
};
use crate::{shared::rows, state::AppState};

/// `EgressResult["pool"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EgressPool {
	Dedicated,
	Shared,
}

/// `EgressResult`: the `egress` object of the `/dkim-key` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Egress {
	pub pool: EgressPool,
	pub address: Option<String>,
	pub hostname: Option<String>,
}

impl Egress {
	/// `SHARED_EGRESS`.
	pub const fn shared() -> Self {
		Self {
			pool: EgressPool::Shared,
			address: None,
			hostname: None,
		}
	}
}

/// `OrgEgress`.
#[derive(Debug, Clone, PartialEq)]
pub struct OrgEgress {
	pub pool: Pool,
	pub provider: MailboxProvider,
	pub reason: EgressReason,
	pub sending_ip_id: Option<String>,
	pub address: Option<String>,
	pub hostname: Option<String>,
	pub day: i64,
	pub daily_cap: Option<i64>,
	pub sent_today: i64,
}

/// `resolveOrgEgress(organizationId, { provider, recipientCount, now })`:
/// in one transaction, lock the organization's primary assignment, its IP
/// and its warm-up, decide where the message leaves from and store the
/// warm-up's new counts.
pub async fn resolve_org_egress(
	pool: &PgPool,
	organization_id: &str,
	provider: MailboxProvider,
	recipient_count: i64,
	now: NaiveDateTime,
) -> anyhow::Result<OrgEgress> {
	let mut tx = pool.begin().await?;

	let Some(assignment) = db::lock_primary_assignment(&mut tx, organization_id).await? else {
		let decision = warmup::resolve_egress_decision(None, provider, recipient_count, now);
		tx.commit().await?;
		return Ok(OrgEgress {
			pool: decision.pool,
			provider: decision.provider,
			reason: decision.reason,
			sending_ip_id: None,
			address: None,
			hostname: None,
			day: decision.day,
			daily_cap: decision.daily_cap,
			sent_today: decision.sent_today,
		});
	};

	let ip = db::lock_ip(&mut tx, &assignment.sending_ip_id).await?;
	let locked_warmup = db::lock_warmup(&mut tx, &assignment.id).await?;
	let snapshot = locked_warmup
		.as_ref()
		.map(|w| w.row.snapshot())
		.transpose()?;

	let decision = warmup::resolve_egress_decision(
		ip.as_ref().map(|ip| EgressAssignment {
			ip_status: &ip.status,
			warmup: snapshot.as_ref(),
		}),
		provider,
		recipient_count,
		now,
	);

	if let (Some(locked), Some(snapshot), Some(next)) =
		(&locked_warmup, &snapshot, &decision.warmup_next)
	{
		if decision.pool == Pool::Dedicated {
			db::store_reservation(
				&mut tx,
				&locked.id,
				next.status,
				&next.sent_today_by_provider,
				next.daily_window_start,
				next.completed_at,
				now,
			)
			.await?;
		} else if next.daily_window_start != snapshot.daily_window_start {
			db::roll_daily_window(
				&mut tx,
				&locked.id,
				&next.sent_today_by_provider,
				next.daily_window_start,
				now,
			)
			.await?;
		}
	}

	tx.commit().await?;

	let dedicated_ip = ip.filter(|_| decision.pool == Pool::Dedicated);
	Ok(OrgEgress {
		pool: decision.pool,
		provider: decision.provider,
		reason: decision.reason,
		sending_ip_id: dedicated_ip.as_ref().map(|ip| ip.id.clone()),
		address: dedicated_ip.as_ref().map(|ip| ip.address.clone()),
		hostname: dedicated_ip.map(|ip| ip.hostname),
		day: decision.day,
		daily_cap: decision.daily_cap,
		sent_today: decision.sent_today,
	})
}

/// What `resolveEgress` answers for an `OrgEgress`: the dedicated IP only
/// when it has a (non-empty) address and hostname; `defer` overflow has no
/// MTA-side hold yet and sends from the shared pool like `shared`.
fn egress_result(egress: OrgEgress) -> Egress {
	match (egress.pool, egress.address, egress.hostname) {
		(Pool::Dedicated, Some(address), Some(hostname))
			if !address.is_empty() && !hostname.is_empty() =>
		{
			Egress {
				pool: EgressPool::Dedicated,
				address: Some(address),
				hostname: Some(hostname),
			}
		}
		_ => Egress::shared(),
	}
}

/// `resolveEgress(organizationId, recipients)`: pick the sending IP for one
/// accepted message and reserve its warmup budget. Never fails the send:
/// any error routes the message through the shared pool.
pub async fn resolve_egress(
	state: &AppState,
	organization_id: &str,
	recipients: &[String],
) -> Egress {
	let Some(first) = recipients.first() else {
		return Egress::shared();
	};
	// One message, one source IP: the first recipient decides which
	// provider's warmup budget the whole message draws from.
	let provider = classify_mailbox_provider(first);
	let recipient_count = i64::try_from(recipients.len()).unwrap_or(i64::MAX);
	match resolve_org_egress(
		&state.db,
		organization_id,
		provider,
		recipient_count,
		rows::now(),
	)
	.await
	{
		Ok(egress) => {
			if egress.reason != EgressReason::NoAssignment {
				tracing::info!(
					"[EGRESS] org={organization_id} pool={} reason={} provider={} day={} sent={}/{}",
					egress.pool.as_str(),
					egress.reason.as_str(),
					egress.provider.as_str(),
					egress.day,
					egress.sent_today,
					egress
						.daily_cap
						.map_or_else(|| "-".to_string(), |cap| cap.to_string()),
				);
			}
			egress_result(egress)
		}
		Err(error) => {
			tracing::error!(
				"[EGRESS] resolve failed for org={organization_id}, using shared pool: {error}"
			);
			Egress::shared()
		}
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::{
		routes::sending_ips::warmup::{DEFAULT_WARMUP_SCHEDULE, ProviderCounts, utc_day_start},
		test_support::{self, Fixture},
	};

	#[test]
	fn shared_egress_serializes_like_typescript() {
		assert_eq!(
			serde_json::to_value(Egress::shared()).unwrap(),
			serde_json::json!({ "pool": "shared", "address": null, "hostname": null })
		);
	}

	fn org_egress(pool: Pool, address: Option<&str>, hostname: Option<&str>) -> OrgEgress {
		OrgEgress {
			pool,
			provider: MailboxProvider::Gmail,
			reason: EgressReason::Assigned,
			sending_ip_id: Some("sip_1".into()),
			address: address.map(Into::into),
			hostname: hostname.map(Into::into),
			day: 1,
			daily_cap: Some(80),
			sent_today: 1,
		}
	}

	#[test]
	fn only_a_dedicated_ip_with_address_and_hostname_is_used() {
		assert_eq!(
			serde_json::to_value(egress_result(org_egress(
				Pool::Dedicated,
				Some("203.0.113.7"),
				Some("mta1.reloop.sh")
			)))
			.unwrap(),
			json!({ "pool": "dedicated", "address": "203.0.113.7", "hostname": "mta1.reloop.sh" })
		);
		assert_eq!(
			egress_result(org_egress(Pool::Dedicated, Some(""), Some("h"))),
			Egress::shared()
		);
		assert_eq!(
			egress_result(org_egress(Pool::Dedicated, None, None)),
			Egress::shared()
		);
		assert_eq!(
			egress_result(org_egress(Pool::Defer, Some("a"), Some("h"))),
			Egress::shared()
		);
	}

	#[tokio::test]
	async fn no_recipients_is_the_shared_pool() {
		let state = test_support::test_state();
		assert_eq!(
			resolve_egress(&state, "org_none", &[]).await,
			Egress::shared()
		);
	}

	/// A dedicated IP assigned to `org` as its primary, with a warm-up
	/// started at `started_at` (`None`: no warm-up row). Returns the IP id.
	async fn assign_ip(
		fx: &Fixture,
		org: &str,
		ip_status: &str,
		warmup: Option<(&str, &str, NaiveDateTime, ProviderCounts, NaiveDateTime)>,
	) -> String {
		let db = &fx.state.db;
		let ip_id = format!("{}_sip", fx.tag);
		let octet = u8::try_from(rand::random::<u32>() % 250 + 1).unwrap();
		let address = format!("198.18.{}.{octet}", rand::random::<u8>());
		sqlx::query(
			r#"INSERT INTO sending_ip (id, address, hostname, kind, status)
			VALUES ($1, $2, 'mta-test.reloop.sh', 'dedicated', $3::sending_ip_status)"#,
		)
		.bind(&ip_id)
		.bind(&address)
		.bind(ip_status)
		.execute(db)
		.await
		.unwrap();
		let osi_id = format!("{}_osi", fx.tag);
		sqlx::query(
			r#"INSERT INTO organization_sending_ip (id, organization_id, sending_ip_id, is_primary)
			VALUES ($1, $2, $3, true)"#,
		)
		.bind(&osi_id)
		.bind(org)
		.bind(&ip_id)
		.execute(db)
		.await
		.unwrap();
		if let Some((status, overflow, started_at, counts, window)) = warmup {
			sqlx::query(
				r#"INSERT INTO ip_warmup (id, organization_sending_ip_id, sending_ip_id,
					organization_id, status, overflow, schedule, started_at,
					sent_today_by_provider, daily_window_start)
				VALUES ($1, $2, $3, $4, $5::ip_warmup_status, $6::ip_warmup_overflow, $7, $8, $9, $10)"#,
			)
			.bind(format!("{}_ipw", fx.tag))
			.bind(&osi_id)
			.bind(&ip_id)
			.bind(org)
			.bind(status)
			.bind(overflow)
			.bind(sqlx::types::Json(&*DEFAULT_WARMUP_SCHEDULE))
			.bind(started_at)
			.bind(sqlx::types::Json(counts))
			.bind(window)
			.execute(db)
			.await
			.unwrap();
		}
		ip_id
	}

	/// Removes the IP (its assignment and warm-up go with the organization).
	async fn remove_ip(fx: &Fixture, ip_id: &str) {
		let db = &fx.state.db;
		let _ = sqlx::query("DELETE FROM ip_warmup WHERE sending_ip_id = $1")
			.bind(ip_id)
			.execute(db)
			.await;
		let _ = sqlx::query("DELETE FROM organization_sending_ip WHERE sending_ip_id = $1")
			.bind(ip_id)
			.execute(db)
			.await;
		let _ = sqlx::query("DELETE FROM sending_ip WHERE id = $1")
			.bind(ip_id)
			.execute(db)
			.await;
	}

	async fn stored_counts(
		fx: &Fixture,
		ip_id: &str,
	) -> (String, serde_json::Value, NaiveDateTime) {
		sqlx::query_as(
			r#"SELECT status::text, sent_today_by_provider, daily_window_start
			FROM ip_warmup WHERE sending_ip_id = $1"#,
		)
		.bind(ip_id)
		.fetch_one(&fx.state.db)
		.await
		.unwrap()
	}

	#[tokio::test]
	async fn reserves_warmup_budget_on_the_dedicated_ip() {
		test_support::with_db(|fx| async move {
			let (org, _) = fx.new_org_with_owner("egress").await;
			let recipients = vec!["ada@gmail.com".to_string(), "bob@example.com".to_string()];

			// No assignment: shared pool, nothing written.
			assert_eq!(
				resolve_egress(&fx.state, &org, &recipients).await,
				Egress::shared()
			);
			let none =
				resolve_org_egress(&fx.state.db, &org, MailboxProvider::Gmail, 1, rows::now())
					.await
					.unwrap();
			assert_eq!(none.reason, EgressReason::NoAssignment);
			assert_eq!(none.pool, Pool::Shared);

			let now = rows::now();
			let yesterday = utc_day_start(now) - chrono::Duration::days(1);
			let ip_id = assign_ip(
				&fx,
				&org,
				"active",
				Some((
					"active",
					"shared",
					now,
					ProviderCounts {
						gmail: 79,
						..Default::default()
					},
					yesterday,
				)),
			)
			.await;

			// Yesterday's counts roll over; the first recipient's provider
			// (gmail) pays for both recipients.
			let egress = resolve_egress(&fx.state, &org, &recipients).await;
			assert_eq!(egress.pool, EgressPool::Dedicated);
			assert_eq!(egress.hostname.as_deref(), Some("mta-test.reloop.sh"));
			let (status, counts, window) = stored_counts(&fx, &ip_id).await;
			assert_eq!(status, "active");
			assert_eq!(
				counts,
				json!({ "gmail": 2, "microsoft": 0, "yahoo": 0, "apple": 0, "other": 0 })
			);
			assert_eq!(window, utc_day_start(now));

			// Over the day-1 gmail cap of 80: overflow to the shared pool and
			// nothing is reserved.
			let over = resolve_org_egress(&fx.state.db, &org, MailboxProvider::Gmail, 79, now)
				.await
				.unwrap();
			assert_eq!(
				(over.pool, over.reason, over.daily_cap, over.sent_today),
				(Pool::Shared, EgressReason::WarmupOverflow, Some(80), 2)
			);
			assert_eq!(over.address, None);
			assert_eq!(stored_counts(&fx, &ip_id).await.1["gmail"], 2);

			remove_ip(&fx, &ip_id).await;
		})
		.await;
	}

	#[tokio::test]
	async fn shared_overflow_still_rolls_the_daily_window() {
		test_support::with_db(|fx| async move {
			let (org, _) = fx.new_org_with_owner("roll").await;
			let now = rows::now();
			let yesterday = utc_day_start(now) - chrono::Duration::days(1);
			let ip_id = assign_ip(
				&fx,
				&org,
				"active",
				Some((
					"paused",
					"shared",
					now,
					ProviderCounts {
						yahoo: 9,
						..Default::default()
					},
					yesterday,
				)),
			)
			.await;
			let egress = resolve_org_egress(&fx.state.db, &org, MailboxProvider::Yahoo, 1, now)
				.await
				.unwrap();
			assert_eq!(
				(egress.pool, egress.reason),
				(Pool::Shared, EgressReason::WarmupPaused)
			);
			let (status, counts, window) = stored_counts(&fx, &ip_id).await;
			assert_eq!(status, "paused");
			assert_eq!(counts["yahoo"], 0);
			assert_eq!(window, utc_day_start(now));
			remove_ip(&fx, &ip_id).await;
		})
		.await;
	}

	#[tokio::test]
	async fn disabled_ip_or_missing_warmup() {
		test_support::with_db(|fx| async move {
			let (org, _) = fx.new_org_with_owner("plain").await;
			let ip_id = assign_ip(&fx, &org, "active", None).await;
			let egress =
				resolve_org_egress(&fx.state.db, &org, MailboxProvider::Other, 3, rows::now())
					.await
					.unwrap();
			assert_eq!(
				(egress.pool, egress.reason, egress.sending_ip_id.as_deref()),
				(
					Pool::Dedicated,
					EgressReason::Assigned,
					Some(ip_id.as_str())
				)
			);
			sqlx::query("UPDATE sending_ip SET status = 'disabled' WHERE id = $1")
				.bind(&ip_id)
				.execute(&fx.state.db)
				.await
				.unwrap();
			let recipients = vec!["x@icloud.com".to_string()];
			assert_eq!(
				resolve_egress(&fx.state, &org, &recipients).await,
				Egress::shared()
			);
			remove_ip(&fx, &ip_id).await;
		})
		.await;
	}
}
