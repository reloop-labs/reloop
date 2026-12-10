//! Email logs, stats, engagement and contact activity against the local
//! Postgres, with numbers worked out by hand from the inserted rows.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{Fixture, NewEmail, at, with_fixture};

fn ids(body: &Value) -> Vec<String> {
	body["data"]
		.as_array()
		.unwrap()
		.iter()
		.map(|row| row["id"].as_str().unwrap().to_string())
		.collect()
}

fn owned(expected: &[&String]) -> Vec<String> {
	expected.iter().map(|id| id.to_string()).collect()
}

/// A campaign of `org` named `name`, with a recipient row for `email_log_id`.
async fn campaign(fx: &Fixture, org: &str, name: &str, email_log_id: Option<&str>) -> String {
	let id = format!("cmp_rs_{}", cuid2::create_id());
	sqlx::query(
		"INSERT INTO campaign (id, organization_id, user_id, name, subject, from_name, from_email, audience_type) \
		 VALUES ($1, $2, $3, $4, 's', 'f', 'f@example.test', 'all')",
	)
	.bind(&id)
	.bind(org)
	.bind(&fx.user)
	.bind(name)
	.execute(&fx.state.db)
	.await
	.unwrap();
	if let Some(email_log_id) = email_log_id {
		sqlx::query(
			"INSERT INTO campaign_recipient (id, campaign_id, organization_id, email, email_log_id) \
			 VALUES ($1 || '_r', $1, $2, 'r@example.test', $3)",
		)
		.bind(&id)
		.bind(org)
		.bind(email_log_id)
		.execute(&fx.state.db)
		.await
		.unwrap();
	}
	id
}

#[tokio::test]
async fn list_shows_display_status_origin_and_filters() {
	with_fixture(|fx| async move {
		let opened = fx
			.email(NewEmail {
				subject: "Opened one",
				to: vec!["ann@example.test"],
				attachments: json!([{"id": "a"}]),
				created_at: at("2025-01-15T09:00:00Z"),
				..Default::default()
			})
			.await;
		fx.event(&opened, "opened", json!({}), at("2025-01-15T09:30:00Z"))
			.await;
		let clicked = fx
			.email(NewEmail {
				subject: "Clicked one",
				created_at: at("2025-01-15T10:00:00Z"),
				apikey_id: Some(&fx.key_id),
				..Default::default()
			})
			.await;
		for kind in ["opened", "clicked"] {
			fx.event(&clicked, kind, json!({}), at("2025-01-15T10:30:00Z"))
				.await;
		}
		let bounced = fx
			.email(NewEmail {
				subject: "Bounced",
				status: "bounced",
				created_at: at("2025-01-15T11:00:00Z"),
				..Default::default()
			})
			.await;
		fx.event(&bounced, "opened", json!({}), at("2025-01-15T11:30:00Z"))
			.await;
		let from_campaign = fx
			.email(NewEmail {
				subject: "Campaign send",
				created_at: at("2025-01-15T12:00:00Z"),
				..Default::default()
			})
			.await;
		let campaign_id = campaign(&fx, &fx.org, "Spring sale", Some(&from_campaign)).await;
		let smtp = fx
			.email(NewEmail {
				subject: "Over SMTP",
				source: "smtp",
				created_at: at("2025-01-15T13:00:00Z"),
				..Default::default()
			})
			.await;
		campaign(&fx, &fx.org, "Ignored for SMTP", Some(&smtp)).await;
		fx.email(NewEmail {
			org: Some(&fx.other_org),
			subject: "Not mine",
			created_at: at("2025-01-15T14:00:00Z"),
			..Default::default()
		})
		.await;

		let reply = fx.get("/v1/emails?limit=10").await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let body = reply.body;
		assert_eq!(body["object"], "list");
		assert_eq!(body["total"], 5);
		assert_eq!(
			ids(&body),
			owned(&[&smtp, &from_campaign, &bounced, &clicked, &opened])
		);
		let by_id = |id: &str| {
			body["data"]
				.as_array()
				.unwrap()
				.iter()
				.find(|row| row["id"] == id)
				.unwrap()
				.clone()
		};
		assert_eq!(by_id(&opened)["status"], "opened");
		assert_eq!(by_id(&opened)["hasAttachments"], true);
		assert_eq!(by_id(&opened)["toEmails"], json!(["ann@example.test"]));
		assert_eq!(by_id(&opened)["createdAt"], "2025-01-15T09:00:00.000Z");
		assert_eq!(by_id(&clicked)["status"], "clicked");
		assert_eq!(by_id(&bounced)["status"], "bounced");
		assert_eq!(by_id(&opened)["origin"], Value::Null);
		assert_eq!(by_id(&opened)["source"], "transactional");
		assert_eq!(by_id(&from_campaign)["source"], "campaign");
		assert_eq!(
			by_id(&from_campaign)["origin"],
			json!({"type": "campaign", "id": campaign_id, "name": "Spring sale"})
		);
		assert_eq!(by_id(&smtp)["source"], "smtp");
		assert_eq!(by_id(&smtp)["origin"], Value::Null);

		for (query, expected) in [
			("status=opened", vec![&bounced, &clicked, &opened]),
			("status=clicked", vec![&clicked]),
			("status=bounced", vec![&bounced]),
			("recipient=ann@example.test", vec![&opened]),
			("search=CLICKED", vec![&clicked]),
			(&format!("api_key_id={}", fx.key_id), vec![&clicked]),
			(
				"start_date=2025-01-15T10:00:00Z&end_date=2025-01-15T11:00:00Z",
				vec![&bounced, &clicked],
			),
			(
				&format!("domain={}", fx.domain),
				vec![&smtp, &from_campaign, &bounced, &clicked, &opened],
			),
			(&format!("domain=other.{}", fx.domain), vec![]),
		] {
			let body = fx.get(&format!("/v1/emails?{query}")).await.body;
			assert_eq!(ids(&body), owned(&expected), "{query}");
			assert_eq!(body["total"], expected.len(), "{query}");
		}

		let first = fx.get("/v1/emails?limit=2").await.body;
		assert_eq!(first["hasMore"], true);
		let cursor = first["nextCursor"].as_str().unwrap();
		let second = fx
			.get(&format!("/v1/emails?limit=2&cursor={cursor}"))
			.await
			.body;
		assert_eq!(ids(&second), owned(&[&bounced, &clicked]));
		assert_eq!(second["page"], 1);
		let paged = fx.get("/v1/emails?limit=2&page=2").await.body;
		assert_eq!(ids(&paged), owned(&[&bounced, &clicked]));
	})
	.await;
}

#[tokio::test]
async fn email_detail_is_scoped_and_ignores_other_organizations_campaigns() {
	with_fixture(|fx| async move {
		let foreign_campaign = campaign(&fx, &fx.other_org, "Someone else's", None).await;
		let tagged = fx
			.email(NewEmail {
				tags: json!([{"name": "Campaign", "value": foreign_campaign}]),
				attachments: json!([{"id": "att_1", "filename": "a.pdf", "contentType": "application/pdf",
					"size": 3, "storagePath": "uploads/a.pdf", "extra": true}]),
				..Default::default()
			})
			.await;
		let foreign = fx
			.email(NewEmail {
				org: Some(&fx.other_org),
				..Default::default()
			})
			.await;

		let missing = fx.get(&format!("/v1/emails/{foreign}")).await;
		assert_eq!(missing.status, StatusCode::NOT_FOUND);
		assert_eq!(missing.body["message"], "Email log not found");

		if !fx.has_request_capture().await {
			return;
		}
		fx.event(&tagged, "delivered", json!({"mx": "x"}), at("2025-01-01T00:00:01Z"))
			.await;
		fx.event(&tagged, "sent", Value::Null, at("2025-01-01T00:00:00Z"))
			.await;
		let reply = fx.get(&format!("/v1/emails/{tagged}")).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let body = reply.body;
		// The tag names a campaign of another organization: not resolved.
		assert_eq!(body["origin"], Value::Null);
		assert_eq!(body["source"], "transactional");
		assert_eq!(
			body["attachments"],
			json!([{"id": "att_1", "filename": "a.pdf", "contentType": "application/pdf", "size": 3, "storagePath": "uploads/a.pdf"}])
		);
		let kinds: Vec<&str> = body["events"]
			.as_array()
			.unwrap()
			.iter()
			.map(|e| e["type"].as_str().unwrap())
			.collect();
		assert_eq!(kinds, ["sent", "delivered"]);
		assert_eq!(body["events"][0]["metadata"], Value::Null);
		assert_eq!(body["events"][0]["requestHeaders"], Value::Null);
		assert_eq!(body["events"][0]["clientIp"], Value::Null);
		for internal in ["tags", "priority", "userId", "apikeyId", "rfcMessageId"] {
			assert!(body.get(internal).is_none(), "{internal}");
		}
		assert_eq!(body["sentAt"], Value::Null);
		assert_eq!(body["size"], 0);
	})
	.await;
}

#[tokio::test]
async fn stats_count_per_utc_bucket() {
	with_fixture(|fx| async move {
		let day = "2025-01-15T";
		let delivered = fx
			.email(NewEmail {
				created_at: at(&format!("{day}01:00:00Z")),
				..Default::default()
			})
			.await;
		fx.event(
			&delivered,
			"opened",
			json!({}),
			at(&format!("{day}02:00:00Z")),
		)
		.await;
		for (status, error, hour) in [
			("bounced", Some("550 PermanentFailure"), "03"),
			("bounced", Some("TransientFailure 4.2.2"), "03"),
			("bounced", None, "05"),
			("spam", None, "05"),
			("pending", None, "05"),
		] {
			fx.email(NewEmail {
				status,
				error,
				created_at: at(&format!("{day}{hour}:00:00Z")),
				..Default::default()
			})
			.await;
		}
		fx.email(NewEmail {
			status: "sent",
			created_at: at("2025-01-16T23:59:59.999Z"),
			..Default::default()
		})
		.await;
		fx.email(NewEmail {
			org: Some(&fx.other_org),
			created_at: at(&format!("{day}01:00:00Z")),
			..Default::default()
		})
		.await;

		let range = "start_date=2025-01-15T00:00:00Z&end_date=2025-01-17T00:00:00Z";
		let reply = fx.get(&format!("/v1/emails/stats?{range}")).await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		assert_eq!(
			reply.body,
			json!({
				"dates": ["2025-01-15T00:00:00.000Z", "2025-01-16T00:00:00.000Z"],
				"sent": [5, 1],
				"delivered": [1, 0],
				"bounced": [3, 0],
				"complaint": [1, 0],
				"opened": [1, 0],
				"rate": [20, 0],
				"bounceBreakdown": {"transient": [1, 0], "permanent": [1, 0], "undetermined": [0, 0]}
			})
		);
		assert!(reply.text.contains(r#""rate":[20,0]"#));

		let hourly = fx
			.get(&format!(
				"/v1/emails/stats?{range}&interval=hour&domain_id={}",
				fx.domain_id
			))
			.await
			.body;
		assert_eq!(
			hourly["dates"],
			json!([
				"2025-01-15T01:00:00.000Z",
				"2025-01-15T03:00:00.000Z",
				"2025-01-15T05:00:00.000Z",
				"2025-01-16T23:00:00.000Z"
			])
		);
		assert_eq!(hourly["sent"], json!([1, 2, 2, 1]));
		// A domain name works too; another organization's domain matches nothing.
		let by_name = fx
			.get(&format!("/v1/emails/stats?{range}&domain_id={}", fx.domain))
			.await
			.body;
		assert_eq!(by_name["sent"], json!([5, 1]));
		let foreign = fx
			.get(&format!(
				"/v1/emails/stats?{range}&domain_id={}",
				fx.other_domain_id
			))
			.await
			.body;
		assert_eq!(foreign["dates"], json!([]));
	})
	.await;
}

#[tokio::test]
async fn engagement_breaks_down_human_opens() {
	with_fixture(|fx| async move {
		let human = fx.email(NewEmail::default()).await;
		let machine = fx.email(NewEmail::default()).await;
		let clicker = fx.email(NewEmail::default()).await;
		let campaign_email = fx.email(NewEmail::default()).await;
		let campaign_id = campaign(&fx, &fx.org, "Engaging", Some(&campaign_email)).await;

		// Wednesday 09:30 UTC = 15:00 in Kolkata.
		fx.event(
			&human,
			"opened",
			json!({"client": "Gmail", "device": "desktop", "country": "DE", "machine": false}),
			at("2025-01-15T09:30:00Z"),
		)
		.await;
		fx.event(
			&human,
			"opened",
			json!({"client": "Gmail"}),
			at("2025-01-15T12:00:00Z"),
		)
		.await;
		fx.event(
			&machine,
			"opened",
			json!({"machine": true, "client": "Apple"}),
			at("2025-01-15T09:00:00Z"),
		)
		.await;
		// Thursday 23:00 UTC = Friday 04:30 in Kolkata; an open inferred from a click.
		fx.event(
			&clicker,
			"opened",
			json!({"inferred": "click", "device": "mobile"}),
			at("2025-01-16T23:00:00Z"),
		)
		.await;
		fx.event(
			&clicker,
			"clicked",
			json!({"device": "mobile", "country": "IN"}),
			at("2025-01-16T23:00:00Z"),
		)
		.await;
		fx.event(
			&campaign_email,
			"opened",
			json!({"client": "Outlook"}),
			at("2025-02-01T00:00:00Z"),
		)
		.await;
		fx.event(
			&campaign_email,
			"delivered",
			json!({}),
			at("2025-01-15T00:00:00Z"),
		)
		.await;

		let range = "start_date=2025-01-01T00:00:00Z&end_date=2025-01-31T00:00:00Z";
		let reply = fx
			.get(&format!("/v1/engagement?{range}&tz=Asia/Kolkata"))
			.await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let body = reply.body;
		assert_eq!(body["object"], "engagement");
		assert_eq!(
			body["totals"],
			json!({"opens": 2, "machineOpens": 1, "clicks": 1})
		);
		assert_eq!(body["clients"], json!([{"name": "Gmail", "count": 1}]));
		let mut devices: Vec<(String, i64)> = body["devices"]
			.as_array()
			.unwrap()
			.iter()
			.map(|d| {
				(
					d["name"].as_str().unwrap().to_string(),
					d["count"].as_i64().unwrap(),
				)
			})
			.collect();
		devices.sort();
		assert_eq!(devices, [("desktop".into(), 1), ("mobile".into(), 1)]);
		assert_eq!(body["countries"].as_array().unwrap().len(), 2);
		let best = &body["bestTime"];
		assert_eq!(best["timeZone"], "Asia/Kolkata");
		assert_eq!(best["sampleSize"], 2);
		assert_eq!(best["best"], Value::Null);
		assert_eq!(best["heatmap"][2][15], 1);
		assert_eq!(best["heatmap"][4][4], 1);

		// P2: a fixed offset applies with its sign: +05:30 is Kolkata time,
		// -08:00 is eight hours behind UTC (not ahead, as a POSIX zone).
		let ahead = fx
			.get(&format!("/v1/engagement?{range}&tz=%2B05:30"))
			.await
			.body;
		assert_eq!(ahead["bestTime"]["timeZone"], "+05:30");
		assert_eq!(ahead["bestTime"]["heatmap"], best["heatmap"]);
		let behind = fx
			.get(&format!("/v1/engagement?{range}&tz=-08:00"))
			.await
			.body;
		assert_eq!(behind["bestTime"]["heatmap"][2][1], 1, "{behind}");
		assert_eq!(behind["bestTime"]["heatmap"][3][15], 1, "{behind}");

		// P1: dates alone are UTC midnight, like `new Date("2025-01-31")`.
		let dates = fx
			.get("/v1/engagement?start_date=2025-01-01&end_date=2025-01-31")
			.await;
		assert_eq!(dates.status, StatusCode::OK, "{}", dates.body);
		assert_eq!(dates.body["totals"], body["totals"]);

		// Unknown zones fall back to UTC; the campaign filter narrows to its emails.
		let utc = fx
			.get(&format!(
				"/v1/engagement?tz=Mars/Base&campaign_id={campaign_id}"
			))
			.await
			.body;
		assert_eq!(utc["bestTime"]["timeZone"], "UTC");
		assert_eq!(
			utc["totals"],
			json!({"opens": 1, "machineOpens": 0, "clicks": 0})
		);
		assert_eq!(utc["clients"], json!([{"name": "Outlook", "count": 1}]));
		assert_eq!(utc["bestTime"]["heatmap"][5][0], 1);
	})
	.await;
}

#[tokio::test]
async fn contact_activity_lists_timelines_and_scores() {
	with_fixture(|fx| async move {
		let address = format!("contact_{}@example.test", fx.org);
		let t = |iso: &str| Some(at(iso));
		let first = fx
			.email(NewEmail {
				to: vec![&address, "cc@example.test"],
				sent_at: t("2025-01-01T00:00:01Z"),
				delivered_at: t("2025-01-01T00:00:02Z"),
				created_at: at("2025-01-01T00:00:00Z"),
				..Default::default()
			})
			.await;
		fx.event(&first, "clicked", json!({"url": "https://x"}), at("2025-01-01T00:02:00Z"))
			.await;
		fx.event(&first, "opened", Value::Null, at("2025-01-01T00:01:00Z"))
			.await;
		let second = fx
			.email(NewEmail {
				to: vec![&address],
				status: "bounced",
				sent_at: t("2025-01-02T00:00:01Z"),
				created_at: at("2025-01-02T00:00:00Z"),
				..Default::default()
			})
			.await;
		fx.event(&second, "bounced", json!({}), at("2025-01-02T00:01:00Z"))
			.await;
		fx.email(NewEmail {
			org: Some(&fx.other_org),
			to: vec![&address],
			..Default::default()
		})
		.await;

		let reply = fx
			.get(&format!("/v1/emails/contact-activity?email={address}&limit=1"))
			.await;
		assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
		let body = reply.body;
		assert_eq!(body["object"], "contact_activity");
		assert_eq!(body["email"], address.as_str());
		assert_eq!(body["total"], 2);
		assert_eq!(body["hasMore"], true);
		assert_eq!(ids(&body), owned(&[&second]));
		assert_eq!(body["data"][0]["status"], "bounced");
		assert_eq!(body["data"][0]["deliveredAt"], Value::Null);
		assert_eq!(
			body["stats"],
			json!({"total": 2, "sent": 2, "delivered": 1, "opened": 1, "clicked": 1, "bounced": 1, "failed": 0, "complained": 0})
		);
		let expected = crate::engagement_score::score_contact_engagement(crate::engagement_score::EngagementInputs {
			total: 2,
			sent: 2,
			delivered: 1,
			opened: 1,
			clicked: 1,
			bounced: 1,
			failed: 0,
			complained: 0,
		});
		assert_eq!(body["engagement"], serde_json::to_value(expected).unwrap());

		let cursor = body["nextCursor"].as_str().unwrap();
		let next = fx
			.get(&format!(
				"/v1/emails/contact-activity?email={address}&limit=1&cursor={cursor}"
			))
			.await
			.body;
		assert_eq!(ids(&next), owned(&[&first]));
		let events = &next["data"][0]["events"];
		assert_eq!(events[0]["type"], "opened");
		assert_eq!(events[0]["metadata"], Value::Null);
		assert_eq!(events[1]["type"], "clicked");
		assert_eq!(events[1]["createdAt"], "2025-01-01T00:02:00.000Z");
		assert_eq!(next["data"][0]["sentAt"], "2025-01-01T00:00:01.000Z");
		assert_eq!(next["data"][0]["toEmails"], json!([address, "cc@example.test"]));

		let nobody = fx
			.get("/v1/emails/contact-activity?email=nobody@example.test")
			.await
			.body;
		assert_eq!(nobody["total"], 0);
		assert_eq!(nobody["engagement"], json!({"score": null, "rating": "New"}));
	})
	.await;
}
