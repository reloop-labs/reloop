//! The whole router against the local Postgres and Redis: response shapes,
//! organization isolation, restricted-key scope, status guards, validation
//! and the recipients query. Nothing here starts a send: launches are
//! simulated by setting the status in the database.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::support::{Fixture, with_fixture};

fn id(campaign: &Value) -> String {
	campaign["id"].as_str().unwrap().to_string()
}

async fn set_status(f: &Fixture, id: &str, status: &str) {
	sqlx::query("UPDATE campaign SET status = $2::campaign_status WHERE id = $1")
		.bind(id)
		.bind(status)
		.execute(&f.state.db)
		.await
		.unwrap();
}

#[tokio::test]
async fn draft_lifecycle_and_response_shape() {
	with_fixture(|f| async move {
		let from = format!("hi@{}", f.domain);
		let created = f
			.create_draft(
				&from,
				json!({"previewText": "  ", "replyTo": " r@x.test ", "csvEmails": ["A@x.test"], "content": [{"type": "doc"}]}),
			)
			.await;
		let cid = id(&created);
		assert!(cid.starts_with("cmp_"));
		assert_eq!(created["status"], "draft");
		assert_eq!(created["replyTo"], "r@x.test");
		assert!(created.get("previewText").is_none(), "{created}");
		assert!(created.get("templateName").is_none());
		assert!(created.get("scheduledAt").is_none());
		assert_eq!(created["content"], json!([{"type": "doc"}]));
		assert_eq!(created["recipientCount"], 0);
		let created_at = created["createdAt"].as_str().unwrap();
		assert!(created_at.ends_with('Z') && created_at.len() == 24, "{created_at}");

		let (status, got) = f.call(&f.key, "GET", &format!("/v1/{cid}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(got, created);

		let (status, updated) = f
			.call(
				&f.key,
				"PATCH",
				&format!("/v1/{cid}"),
				Some(json!({"name": " Renamed ", "replyTo": "", "csvEmails": [" B@X.test ", "nope", "b@x.test"]})),
			)
			.await;
		assert_eq!(status, StatusCode::OK, "{updated}");
		assert_eq!(updated["name"], "Renamed");
		assert!(updated.get("replyTo").is_none());
		let stored: Value = sqlx::query_scalar("SELECT csv_emails FROM campaign WHERE id = $1")
			.bind(&cid)
			.fetch_one(&f.state.db)
			.await
			.unwrap();
		assert_eq!(stored, json!(["b@x.test"]));

		let (status, list) = f
			.call(&f.key, "GET", "/v1/list?search=renam&status=draft,sent", None)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(list["total"], 1);
		assert_eq!(list["campaigns"][0]["id"], cid.as_str());
		assert_eq!(list["hasMore"], false);
		assert_eq!(list["nextCursor"], Value::Null);
		assert_eq!((list["page"].as_i64(), list["limit"].as_i64()), (Some(1), Some(10)));
		let (_, none) = f.call(&f.key, "GET", "/v1/list?search=50%25_", None).await;
		assert_eq!(none["total"], 0);

		let (status, copy) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/duplicate"), None)
			.await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(copy["name"], "Renamed (Copy)");
		assert_eq!(copy["status"], "draft");
		assert_ne!(copy["id"], cid.as_str());

		let (status, deleted) = f.call(&f.key, "DELETE", &format!("/v1/{cid}"), None).await;
		assert_eq!(status, StatusCode::OK);
		assert_eq!(deleted, json!({"success": true, "id": cid}));
		let (status, gone) = f.call(&f.key, "GET", &format!("/v1/{cid}"), None).await;
		assert_eq!(status, StatusCode::NOT_FOUND);
		assert_eq!(gone["message"], "Campaign not found");
		assert_eq!(gone["code"], "not_found");
	})
	.await;
}

#[tokio::test]
async fn list_paginates_by_page_and_cursor() {
	with_fixture(|f| async move {
		let from = format!("hi@{}", f.domain);
		for _ in 0..3 {
			f.create_draft(&from, json!({})).await;
		}
		let (_, first) = f.call(&f.key, "GET", "/v1/list?limit=2", None).await;
		assert_eq!(first["total"], 3);
		assert_eq!(first["hasMore"], true);
		let cursor = first["nextCursor"].as_str().unwrap().to_string();
		let (_, second) = f
			.call(
				&f.key,
				"GET",
				&format!("/v1/list?limit=2&cursor={cursor}"),
				None,
			)
			.await;
		assert_eq!(second["campaigns"].as_array().unwrap().len(), 1);
		assert_eq!(second["hasMore"], false);
		let (_, by_page) = f.call(&f.key, "GET", "/v1/list?limit=2&page=2", None).await;
		assert_eq!(by_page["campaigns"], second["campaigns"]);
		let (status, deep) = f
			.call(&f.key, "GET", "/v1/list?limit=100&page=102", None)
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(deep["errors"][0]["path"], "/cursor");
		let (status, _) = f.call(&f.key, "GET", "/v1/list?cursor=garbage", None).await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
	})
	.await;
}

#[tokio::test]
async fn other_organizations_cannot_see_or_touch_a_campaign() {
	with_fixture(|f| async move {
		let cid = id(&f.create_draft(&format!("hi@{}", f.domain), json!({})).await);
		let other = &f.other_org_key;
		for (method, path, body) in [
			("GET", format!("/v1/{cid}"), None),
			("PATCH", format!("/v1/{cid}"), Some(json!({"name": "x"}))),
			("DELETE", format!("/v1/{cid}"), None),
			("POST", format!("/v1/{cid}/duplicate"), None),
			("POST", format!("/v1/{cid}/send"), None),
			("POST", format!("/v1/{cid}/cancel"), None),
			(
				"POST",
				format!("/v1/{cid}/test"),
				Some(json!({"to": "a@b.test"})),
			),
			("GET", format!("/v1/{cid}/recipients"), None),
		] {
			let (status, _) = f.call(other, method, &path, body).await;
			assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
		}
		let (_, list) = f.call(other, "GET", "/v1/list", None).await;
		assert_eq!(list["total"], 0);
		assert_eq!(f.status_of(&cid).await, "draft");
	})
	.await;
}

#[tokio::test]
async fn restricted_keys_stay_inside_their_scope() {
	with_fixture(|f| async move {
		let scoped = &f.restricted_key;
		let inside = format!("hi@{}", f.domain);
		let outside = format!("hi@{}", f.other_domain);

		// Create: from must be in scope, even for a draft (and when empty).
		let body = |from: &str| json!({"name": "S", "audienceType": "all", "fromEmail": from});
		let (status, error) = f
			.call(scoped, "POST", "/v1/create", Some(body(&outside)))
			.await;
		assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
		assert_eq!(
			error["message"],
			"From address not allowed for this API key"
		);
		let (status, _) = f.call(scoped, "POST", "/v1/create", Some(body(""))).await;
		assert_eq!(status, StatusCode::FORBIDDEN);
		let (status, mine) = f
			.call(scoped, "POST", "/v1/create", Some(body(&inside)))
			.await;
		assert_eq!(status, StatusCode::OK, "{mine}");
		let mine = id(&mine);

		// Moving its own campaign out of scope is refused.
		let (status, _) = f
			.call(
				scoped,
				"PATCH",
				&format!("/v1/{mine}"),
				Some(json!({"fromEmail": outside})),
			)
			.await;
		assert_eq!(status, StatusCode::FORBIDDEN);

		// A campaign from outside the scope does not exist for the key.
		let theirs = id(&f.create_draft(&outside, json!({})).await);
		for (method, path, body) in [
			("GET", format!("/v1/{theirs}"), None),
			("PATCH", format!("/v1/{theirs}"), Some(json!({"name": "x"}))),
			("DELETE", format!("/v1/{theirs}"), None),
			("POST", format!("/v1/{theirs}/duplicate"), None),
			("POST", format!("/v1/{theirs}/send"), None),
			(
				"POST",
				format!("/v1/{theirs}/schedule"),
				Some(json!({"scheduledAt": "2099-01-01T00:00:00Z"})),
			),
			(
				"POST",
				format!("/v1/{theirs}/test"),
				Some(json!({"to": "a@b.test"})),
			),
			("GET", format!("/v1/{theirs}/recipients"), None),
		] {
			let (status, _) = f.call(scoped, method, &path, body).await;
			assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
		}
		let (_, list) = f.call(scoped, "GET", "/v1/list", None).await;
		assert_eq!(list["total"], 1);
		assert_eq!(list["campaigns"][0]["id"], mine.as_str());
		let (_, all) = f.call(&f.key, "GET", "/v1/list", None).await;
		assert_eq!(all["total"], 2);
	})
	.await;
}

#[tokio::test]
async fn status_transitions_are_guarded() {
	with_fixture(|f| async move {
		let cid = id(&f.create_draft(&format!("hi@{}", f.domain), json!({})).await);
		let (status, error) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/resume"), None)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		assert_eq!(error["message"], "Campaign cannot be resumed");
		let (status, _) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/unschedule"), None)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, _) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/cancel"), None)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);

		set_status(&f, &cid, "sending").await;
		let (status, error) = f
			.call(
				&f.key,
				"PATCH",
				&format!("/v1/{cid}"),
				Some(json!({"name": "x"})),
			)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		assert_eq!(error["message"], "Campaign cannot be edited");
		let (status, error) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/send"), None)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		assert_eq!(error["why"], format!("Campaign \"{cid}\" is sending."));
		let (status, _) = f.call(&f.key, "DELETE", &format!("/v1/{cid}"), None).await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, _) = f
			.call(
				&f.key,
				"POST",
				&format!("/v1/{cid}/schedule"),
				Some(json!({"scheduledAt": "2099-01-01T00:00:00Z"})),
			)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);

		// Cancel: pending recipients are skipped and counted.
		for email in ["a@x.test", "b@x.test"] {
			sqlx::query(
				"INSERT INTO campaign_recipient (id, campaign_id, organization_id, email, status) \
				 VALUES ($1, $2, $3, $4, 'pending')",
			)
			.bind(format!("crcp_{}", cuid2::create_id()))
			.bind(&cid)
			.bind(&f.org)
			.bind(email)
			.execute(&f.state.db)
			.await
			.unwrap();
		}
		let (status, cancelled) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/cancel"), None)
			.await;
		assert_eq!(status, StatusCode::OK, "{cancelled}");
		assert_eq!(cancelled["status"], "cancelled");
		assert_eq!(cancelled["skippedCount"], 2);
		let (status, _) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/cancel"), None)
			.await;
		assert_eq!(status, StatusCode::CONFLICT);
		let (status, _) = f.call(&f.key, "DELETE", &format!("/v1/{cid}"), None).await;
		assert_eq!(status, StatusCode::OK);
	})
	.await;
}

#[tokio::test]
async fn validation_and_business_rule_errors() {
	with_fixture(|f| async move {
		let from = format!("hi@{}", f.domain);
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({"name": "x"})))
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		assert_eq!(error["errors"][0]["path"], "/audienceType");
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({"name": "  ", "audienceType": "all"})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["message"], "Campaign name is required");
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({"name": "x", "audienceType": "csv", "csvEmails": ["nope"]})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["why"], "CSV audience has no valid emails.");
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({"name": "x", "audienceType": "group"})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["why"], "A group id is required.");
		let (status, error) = f
			.call(
				&f.key,
				"POST",
				"/v1/create",
				Some(json!({"name": "x", "audienceType": "all", "subject": "s", "fromEmail": from, "scheduledAt": "2001-01-01T00:00:00Z"})),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["message"], "Invalid schedule time");
		let (status, error) = f
			.call(
				&f.key,
				"POST",
				"/v1/create",
				Some(json!({"name": "x", "audienceType": "all", "subject": "s", "fromEmail": "a@unknown.test", "sendImmediately": true})),
			)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["message"], "Sender domain is not verified");
		let (status, _) = f.call(&f.key, "POST", "/v1/create", None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

		// Templates must be the organization's own.
		let tid = format!("tmpl_{}", cuid2::create_id());
		sqlx::query(
			"INSERT INTO template (id, name, organization_id, created_by_user_id, slug) VALUES ($1, 'Other', $2, $3, $1)",
		)
		.bind(&tid)
		.bind(&f.other_org)
		.bind(&f.user)
		.execute(&f.state.db)
		.await
		.unwrap();
		let (status, error) = f
			.call(&f.key, "POST", "/v1/create", Some(json!({"name": "x", "audienceType": "all", "templateId": tid})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["message"], "Template not found");

		let cid = id(&f.create_draft(&from, json!({})).await);
		let (status, error) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/schedule"), Some(json!({"scheduledAt": "tomorrow"})))
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
		let (status, error) = f
			.call(&f.key, "POST", &format!("/v1/{cid}/test"), Some(json!({"to": "nobody"})))
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		assert_eq!(error["why"], "A valid recipient email is required.");
		let (status, _) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?category=clicked&cursor=abc"), None)
			.await;
		assert_eq!(status, StatusCode::BAD_REQUEST);
		let (status, _) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?status=bogus"), None)
			.await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
		let long = "a".repeat(300);
		let (status, _) = f.call(&f.key, "GET", &format!("/v1/{long}"), None).await;
		assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
	})
	.await;
}

#[tokio::test]
async fn recipients_are_categorised_counted_and_searchable() {
	with_fixture(|f| async move {
		let cid = id(&f.create_draft(&format!("hi@{}", f.domain), json!({})).await);
		set_status(&f, &cid, "sent").await;
		f.contact("unsub@x.test", "unsubscribed").await;
		f.contact("blocked@x.test", "blocked").await;
		let ada = f.contact("ada@x.test", "subscribed").await;
		sqlx::query("UPDATE contact SET first_name = 'Ada', last_name = 'Lovelace' WHERE id = $1")
			.bind(&ada)
			.execute(&f.state.db)
			.await
			.unwrap();
		let supp = f.contact("supp@x.test", "subscribed").await;
		sqlx::query("UPDATE contact SET suppression_reason = 'hard_bounce' WHERE id = $1")
			.bind(&supp)
			.execute(&f.state.db)
			.await
			.unwrap();
		for (email, status, error) in [
			("unsub@x.test", "sent", None),
			("blocked@x.test", "skipped", None),
			("ada@x.test", "sent", None),
			("supp@x.test", "skipped", None),
			("failed@x.test", "failed", Some("550 bounce")),
			("spam@x.test", "failed", Some("spam complaint")),
		] {
			sqlx::query(
				"INSERT INTO campaign_recipient (id, campaign_id, organization_id, email, status, error, created_at, updated_at) \
				 VALUES ($1, $2, $3, $4, $5::campaign_recipient_status, $6, now(), now())",
			)
			.bind(format!("crcp_{}", cuid2::create_id()))
			.bind(&cid)
			.bind(&f.org)
			.bind(email)
			.bind(status)
			.bind(error)
			.execute(&f.state.db)
			.await
			.unwrap();
		}
		let (status, all) = f.call(&f.key, "GET", &format!("/v1/{cid}/recipients"), None).await;
		assert_eq!(status, StatusCode::OK, "{all}");
		assert_eq!(all["total"], 6);
		assert_eq!(all["limit"], 50);
		assert_eq!(all["links"], json!([]));
		assert_eq!(
			all["counts"],
			json!({"unsubscribed": 1, "bounced": 2, "suppressed": 2, "complained": 1, "clicked": 0, "clickedTotal": 0, "all": 5})
		);
		let category = |email: &str| {
			all["recipients"]
				.as_array()
				.unwrap()
				.iter()
				.find(|r| r["email"] == email)
				.map(|r| r["category"].clone())
				.unwrap()
		};
		assert_eq!(category("unsub@x.test"), "unsubscribed");
		assert_eq!(category("blocked@x.test"), "blocked");
		assert_eq!(category("supp@x.test"), "suppressed");
		assert_eq!(category("failed@x.test"), "bounced");
		assert_eq!(category("spam@x.test"), "complained");
		assert_eq!(category("ada@x.test"), Value::Null);

		let (_, found) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?search=lovelace"), None)
			.await;
		assert_eq!(found["total"], 1);
		assert_eq!(found["recipients"][0]["contactName"], "Ada Lovelace");
		let (_, suppressed) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?category=suppressed"), None)
			.await;
		assert_eq!(suppressed["total"], 2);
		let (_, failed) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?status=failed&category=bounced"), None)
			.await;
		assert_eq!(failed["total"], 2);

		let (_, page) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?limit=4"), None)
			.await;
		assert_eq!(page["hasMore"], true);
		let cursor = page["nextCursor"].as_str().unwrap().to_string();
		let (_, rest) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?limit=4&cursor={cursor}"), None)
			.await;
		assert_eq!(rest["recipients"].as_array().unwrap().len(), 2);
		let (_, clicked) = f
			.call(&f.key, "GET", &format!("/v1/{cid}/recipients?category=clicked"), None)
			.await;
		assert_eq!(clicked["total"], 0);
		assert_eq!(clicked["nextCursor"], Value::Null);
	})
	.await;
}

#[tokio::test]
async fn landing_card_health_and_openapi_are_public() {
	with_fixture(|f| async move {
		for path in ["", "/agent-card.json", "/health", "/openapi/json"] {
			let (status, _) = f.call("", "GET", path, None).await;
			assert_eq!(status, StatusCode::OK, "{path}");
		}
		let (_, spec) = f.call("", "GET", "/openapi/json", None).await;
		let paths = spec["paths"].as_object().unwrap();
		assert_eq!(paths.len(), 11, "{:?}", paths.keys());
		let mut operations = 0;
		for item in paths.values() {
			for (method, op) in item.as_object().unwrap() {
				operations += 1;
				for field in ["operationId", "summary", "description"] {
					assert!(
						op[field].as_str().is_some_and(|v| !v.is_empty()),
						"{method} {field}"
					);
				}
			}
		}
		assert_eq!(operations, 13);
		assert_eq!(
			spec["paths"]["/api/campaigns/v1/{id}/recipients"]["get"]["operationId"],
			"getApiCampaignsV1ByIdRecipients"
		);
		let (status, _) = f.call("", "GET", "/v1/list", None).await;
		assert_eq!(status, StatusCode::UNAUTHORIZED);
	})
	.await;
}
