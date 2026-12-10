//! How an email entered Reloop (`source`) and the campaign or automation
//! that sent it (`origin`). Shares its rules with `@reloop/db`'s
//! `email-send-source.ts`, which the other services use.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::db;

/// `email_send_source` enum values.
const SOURCES: [&str; 4] = ["transactional", "campaign", "automation", "smtp"];

pub fn is_email_send_source(value: Option<&str>) -> bool {
	value.is_some_and(|value| SOURCES.contains(&value))
}

/// The `name` of each `{name, value}` tag that has a string name.
fn tags(tags: &Value) -> impl Iterator<Item = &serde_json::Map<String, Value>> {
	tags.as_array()
		.into_iter()
		.flatten()
		.filter_map(Value::as_object)
}

/// A campaign tag wins, then automation; untagged sends are transactional.
pub fn source_from_tags(value: &Value) -> &'static str {
	for tag in tags(value) {
		let Some(name) = tag.get("name").and_then(Value::as_str) else {
			continue;
		};
		match name.to_lowercase().as_str() {
			"campaign" => return "campaign",
			"automation" => return "automation",
			_ => {}
		}
	}
	"transactional"
}

/// The value of the first tag named `name`, case-insensitively.
pub fn tag_value<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
	let needle = name.to_lowercase();
	tags(value)
		.find(|tag| {
			tag.get("name")
				.and_then(Value::as_str)
				.is_some_and(|tag_name| tag_name.to_lowercase() == needle)
		})
		.and_then(|tag| tag.get("value"))
		.and_then(Value::as_str)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OriginType {
	Campaign,
	Automation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct EmailSendOrigin {
	#[serde(rename = "type")]
	pub kind: OriginType,
	pub id: String,
	pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEmailSend {
	pub source: String,
	pub origin: Option<EmailSendOrigin>,
}

/// The stored source when valid, else the one implied by the tags.
fn base_source(stored: Option<&str>, tags: &Value) -> String {
	match stored {
		Some(stored) if is_email_send_source(Some(stored)) => stored.to_string(),
		_ => source_from_tags(tags).to_string(),
	}
}

/// One email (detail view). The `campaign` / `automation` tags name the
/// origin; without them the recipient / step-run rows are looked up.
pub async fn resolve_email_send(
	pool: &PgPool,
	organization_id: &str,
	email_log_id: &str,
	stored_source: Option<&str>,
	tags: &Value,
) -> sqlx::Result<ResolvedEmailSend> {
	let source = base_source(stored_source, tags);
	if source != "smtp" {
		let campaign = db::find_campaign_origin(
			pool,
			organization_id,
			email_log_id,
			tag_value(tags, "campaign"),
		)
		.await?;
		if let Some((id, name)) = campaign {
			return Ok(ResolvedEmailSend {
				source: "campaign".into(),
				origin: Some(EmailSendOrigin {
					kind: OriginType::Campaign,
					id,
					name,
				}),
			});
		}
		let automation = db::find_automation_origin(
			pool,
			organization_id,
			email_log_id,
			tag_value(tags, "automation"),
		)
		.await?;
		if let Some((id, name)) = automation {
			return Ok(ResolvedEmailSend {
				source: "automation".into(),
				origin: Some(EmailSendOrigin {
					kind: OriginType::Automation,
					id,
					name,
				}),
			});
		}
	}
	Ok(ResolvedEmailSend {
		source,
		origin: None,
	})
}

/// One email of a list page.
pub struct SendKey<'a> {
	pub id: &'a str,
	pub source: Option<&'a str>,
	pub tags: &'a Value,
}

/// A list page: two queries for the whole page, whatever its size.
pub async fn resolve_email_sends(
	pool: &PgPool,
	organization_id: &str,
	logs: &[SendKey<'_>],
) -> sqlx::Result<HashMap<String, ResolvedEmailSend>> {
	if logs.is_empty() {
		return Ok(HashMap::new());
	}
	let ids: Vec<String> = logs.iter().map(|log| log.id.to_string()).collect();
	let (campaigns, automations) = tokio::try_join!(
		db::campaign_origins(pool, organization_id, &ids),
		db::automation_origins(pool, organization_id, &ids),
	)?;
	Ok(combine_sends(logs, campaigns, automations))
}

/// Rows are `(email_log_id, origin id, origin name)`; a later row for the
/// same email replaces an earlier one, as the TypeScript `Map.set` did.
pub fn combine_sends(
	logs: &[SendKey<'_>],
	campaigns: Vec<(String, String, String)>,
	automations: Vec<(String, String, String)>,
) -> HashMap<String, ResolvedEmailSend> {
	let by_log = |rows: Vec<(String, String, String)>, kind: OriginType| {
		rows.into_iter()
			.map(|(email_log_id, id, name)| (email_log_id, EmailSendOrigin { kind, id, name }))
			.collect::<HashMap<_, _>>()
	};
	let mut campaign_by_log = by_log(campaigns, OriginType::Campaign);
	let mut automation_by_log = by_log(automations, OriginType::Automation);

	logs.iter()
		.map(|log| {
			let source = base_source(log.source, log.tags);
			let resolved = if source == "smtp" {
				ResolvedEmailSend {
					source,
					origin: None,
				}
			} else if let Some(origin) = campaign_by_log.remove(log.id) {
				ResolvedEmailSend {
					source: "campaign".into(),
					origin: Some(origin),
				}
			} else if let Some(origin) = automation_by_log.remove(log.id) {
				ResolvedEmailSend {
					source: "automation".into(),
					origin: Some(origin),
				}
			} else {
				ResolvedEmailSend {
					source,
					origin: None,
				}
			};
			(log.id.to_string(), resolved)
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn campaign_tag_wins() {
		assert_eq!(
			source_from_tags(&json!([{"name": "campaign", "value": "cmp_1"}])),
			"campaign"
		);
	}

	#[test]
	fn automation_tag_maps_to_automation() {
		assert_eq!(
			source_from_tags(&json!([{"name": "automation", "value": "auto_1"}])),
			"automation"
		);
	}

	#[test]
	fn untagged_api_sends_are_transactional() {
		assert_eq!(source_from_tags(&json!([])), "transactional");
		assert_eq!(source_from_tags(&json!(null)), "transactional");
		assert_eq!(
			source_from_tags(&json!([{"name": "env", "value": "prod"}])),
			"transactional"
		);
	}

	#[test]
	fn reads_a_tag_case_insensitively() {
		assert_eq!(
			tag_value(&json!([{"name": "Campaign", "value": "cmp_9"}]), "campaign"),
			Some("cmp_9")
		);
		assert_eq!(tag_value(&json!([{"value": "x"}]), "campaign"), None);
	}

	#[test]
	fn accepts_known_sources_only() {
		assert!(is_email_send_source(Some("campaign")));
		assert!(is_email_send_source(Some("smtp")));
		assert!(!is_email_send_source(Some("broadcast")));
		assert!(!is_email_send_source(None));
	}

	#[test]
	fn smtp_sends_never_get_an_origin_and_campaigns_win() {
		let tags = json!([]);
		let logs = [
			SendKey {
				id: "a",
				source: Some("smtp"),
				tags: &tags,
			},
			SendKey {
				id: "b",
				source: Some("transactional"),
				tags: &tags,
			},
			SendKey {
				id: "c",
				source: Some("transactional"),
				tags: &tags,
			},
		];
		let row = |log: &str, id: &str| (log.to_string(), id.to_string(), format!("{id} name"));
		let resolved = combine_sends(
			&logs,
			vec![row("a", "cmp_a"), row("b", "cmp_b")],
			vec![row("b", "auto_b"), row("c", "auto_c")],
		);
		assert_eq!(resolved["a"].source, "smtp");
		assert!(resolved["a"].origin.is_none());
		assert_eq!(resolved["b"].source, "campaign");
		assert_eq!(resolved["b"].origin.as_ref().unwrap().id, "cmp_b");
		assert_eq!(resolved["c"].source, "automation");
		assert_eq!(
			serde_json::to_value(resolved["c"].origin.as_ref().unwrap()).unwrap(),
			json!({"type": "automation", "id": "auto_c", "name": "auto_c name"})
		);
	}
}
