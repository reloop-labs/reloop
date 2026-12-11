//! A contact's custom properties: reading them back and the replace-all
//! upsert (`routes/contact/utils/upsert-contact-properties.ts`).
//!
//! The upsert replaces the whole set: values not in the request are
//! soft-deleted, unknown names create org-wide definitions (typed after the
//! first value), and a value whose type disagrees with its definition is a
//! 400. Every statement is batched, so a request costs a fixed number of
//! queries whatever its size (the request caps it at 100 properties).

use std::{collections::HashMap, sync::LazyLock};

use chrono::NaiveDateTime;
use regex::Regex;
use reloop_service::ApiResult;
use serde_json::{Map, Value};
use sqlx::PgConnection;

use super::{
	errors,
	shared::{js_number_json, js_number_string, now},
};

/// `(name, value, type)` of a contact's live values on live definitions,
/// with numbers as numbers (`finalizeContactCreation_step6`, update).
pub async fn typed_properties(
	conn: &mut PgConnection,
	contact_id: &str,
	organization_id: &str,
) -> Result<Map<String, Value>, sqlx::Error> {
	let rows: Vec<(String, String, String)> = sqlx::query_as(
		"SELECT cp.property_name, cpv.value, cp.property_type::text
		 FROM contact_property_value cpv
		 JOIN contact_property cp ON cpv.property_id = cp.id
		 WHERE cpv.contact_id = $1 AND cpv.organization_id = $2
		   AND cp.deleted_at IS NULL AND cpv.deleted_at IS NULL",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_all(conn)
	.await?;
	Ok(rows
		.into_iter()
		.map(|(name, value, kind)| {
			let value = if kind == "number" {
				js_number_json(&value)
			} else {
				Value::String(value)
			};
			(name, value)
		})
		.collect())
}

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9_]+$").unwrap());
static SCRIPT: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)<script[^>]*>[\s\S]*?</script>").unwrap());
static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[^>]+(>|$)").unwrap());

/// `sanitizeText`: strips `<script>` blocks, then any tag.
pub fn sanitize_text(value: &str) -> String {
	let without_scripts = SCRIPT.replace_all(value, "");
	TAG.replace_all(&without_scripts, "").into_owned()
}

fn kind_of(value: &Value) -> &'static str {
	if value.is_number() {
		"number"
	} else {
		"string"
	}
}

/// The text stored for `value` (already validated as a string or number).
fn stored_text(value: &Value) -> String {
	match value {
		Value::Number(n) => js_number_string(n.as_f64().unwrap_or(f64::NAN)),
		Value::String(s) => sanitize_text(s),
		other => other.to_string(),
	}
}

#[derive(sqlx::FromRow)]
struct CurrentValue {
	id: String,
	property_name: String,
	property_id: String,
	deleted_at: Option<NaiveDateTime>,
}

#[derive(sqlx::FromRow)]
struct Definition {
	id: String,
	property_name: String,
	property_type: String,
	deleted_at: Option<NaiveDateTime>,
}

/// Replaces the contact's properties with `properties`. Run inside the
/// caller's transaction: a type mismatch rolls back everything before it.
pub async fn upsert(
	conn: &mut PgConnection,
	contact_id: &str,
	organization_id: &str,
	user_id: &str,
	properties: &Map<String, Value>,
) -> ApiResult<()> {
	if let Some(name) = properties.keys().find(|name| !NAME.is_match(name)) {
		return Err(errors::property_invalid_name(name));
	}
	let names: Vec<String> = properties.keys().cloned().collect();
	let db = errors::database;

	// Soft-deleted values too, so a restore UPDATEs instead of INSERTing
	// into cpv_unique_contact_property_value.
	let current: Vec<CurrentValue> = sqlx::query_as(
		"SELECT cpv.id, cp.property_name, cpv.property_id, cpv.deleted_at
		 FROM contact_property_value cpv
		 JOIN contact_property cp ON cpv.property_id = cp.id
		 WHERE cpv.contact_id = $1 AND cpv.organization_id = $2",
	)
	.bind(contact_id)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await
	.map_err(db)?;

	let now = now();
	let stale: Vec<&str> = current
		.iter()
		.filter(|v| v.deleted_at.is_none() && !properties.contains_key(&v.property_name))
		.map(|v| v.id.as_str())
		.collect();
	if !stale.is_empty() {
		sqlx::query(
			"UPDATE contact_property_value SET deleted_at = $2, updated_at = $2 WHERE id = ANY($1)",
		)
		.bind(&stale)
		.bind(now)
		.execute(&mut *conn)
		.await
		.map_err(db)?;
	}
	if names.is_empty() {
		return Ok(());
	}

	let definitions: Vec<Definition> = sqlx::query_as(
		"SELECT id, property_name, property_type::text AS property_type, deleted_at
		 FROM contact_property
		 WHERE property_name = ANY($1) AND organization_id = $2",
	)
	.bind(&names)
	.bind(organization_id)
	.fetch_all(&mut *conn)
	.await
	.map_err(db)?;

	// Soft-deleted definitions are restored instead of re-created.
	let restore: Vec<&str> = definitions
		.iter()
		.filter(|d| d.deleted_at.is_some())
		.map(|d| d.id.as_str())
		.collect();
	if !restore.is_empty() {
		sqlx::query(
			"UPDATE contact_property SET deleted_at = NULL, updated_at = $2 WHERE id = ANY($1)",
		)
		.bind(&restore)
		.bind(now)
		.execute(&mut *conn)
		.await
		.map_err(db)?;
	}

	let mut info: HashMap<String, (String, String)> = definitions
		.into_iter()
		.map(|d| (d.property_name, (d.id, d.property_type)))
		.collect();

	// Unknown names: new definitions typed after their first value.
	let missing: Vec<&String> = names.iter().filter(|n| !info.contains_key(*n)).collect();
	if !missing.is_empty() {
		let ids: Vec<String> = missing
			.iter()
			.map(|_| format!("cp_{}", cuid2::create_id()))
			.collect();
		let kinds: Vec<&str> = missing.iter().map(|n| kind_of(&properties[*n])).collect();
		let created: Vec<(String, String, String)> = sqlx::query_as(
			"INSERT INTO contact_property
			   (id, property_name, property_type, organization_id, user_id, created_at, updated_at)
			 SELECT id, name, kind::property_type, $4, $5, $6, $6
			 FROM UNNEST($1::text[], $2::text[], $3::text[]) AS t(id, name, kind)
			 ON CONFLICT (property_name, organization_id)
			 DO UPDATE SET deleted_at = NULL, updated_at = $6
			 RETURNING property_name, id, property_type::text",
		)
		.bind(&ids)
		.bind(&missing)
		.bind(&kinds)
		.bind(organization_id)
		.bind(user_id)
		.bind(now)
		.fetch_all(&mut *conn)
		.await
		.map_err(db)?;
		for (name, id, kind) in created {
			info.insert(name, (id, kind));
		}
	}

	let existing_by_property: HashMap<&str, &str> = current
		.iter()
		.map(|v| (v.property_id.as_str(), v.id.as_str()))
		.collect();

	let (mut update_ids, mut update_values) = (Vec::new(), Vec::new());
	let (mut insert_ids, mut insert_properties, mut insert_values) =
		(Vec::new(), Vec::new(), Vec::new());
	for (name, value) in properties {
		let Some((property_id, kind)) = info.get(name) else {
			continue;
		};
		let incoming = kind_of(value);
		if incoming != kind {
			return Err(errors::property_type_mismatch(name, kind, incoming));
		}
		let text = stored_text(value);
		match existing_by_property.get(property_id.as_str()) {
			Some(value_id) => {
				update_ids.push(value_id.to_string());
				update_values.push(text);
			}
			None => {
				insert_ids.push(format!("cpv_{}", cuid2::create_id()));
				insert_properties.push(property_id.clone());
				insert_values.push(text);
			}
		}
	}

	if !update_ids.is_empty() {
		sqlx::query(
			"UPDATE contact_property_value cpv
			 SET value = t.value, updated_at = $3, deleted_at = NULL
			 FROM UNNEST($1::text[], $2::text[]) AS t(id, value)
			 WHERE cpv.id = t.id",
		)
		.bind(&update_ids)
		.bind(&update_values)
		.bind(now)
		.execute(&mut *conn)
		.await
		.map_err(db)?;
	}
	if !insert_ids.is_empty() {
		sqlx::query(
			"INSERT INTO contact_property_value
			   (id, contact_id, property_id, value, organization_id, user_id, created_at, updated_at)
			 SELECT id, $4, property_id, value, $5, $6, $7, $7
			 FROM UNNEST($1::text[], $2::text[], $3::text[]) AS t(id, property_id, value)",
		)
		.bind(&insert_ids)
		.bind(&insert_properties)
		.bind(&insert_values)
		.bind(contact_id)
		.bind(organization_id)
		.bind(user_id)
		.bind(now)
		.execute(&mut *conn)
		.await
		.map_err(db)?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn strips_scripts_and_tags_like_ts() {
		assert_eq!(sanitize_text("Hi <b>there</b>"), "Hi there");
		assert_eq!(sanitize_text("a<SCRIPT src=x>alert(1)</script>b"), "ab");
		assert_eq!(sanitize_text("x <img src=y"), "x ");
		// The TS regex treats an unclosed `<` as a tag running to the end.
		assert_eq!(sanitize_text("1 < 2"), "1 ");
	}

	#[test]
	fn values_are_stored_like_string_of_number() {
		assert_eq!(stored_text(&json!(5)), "5");
		assert_eq!(stored_text(&json!(5.0)), "5");
		assert_eq!(stored_text(&json!(0.5)), "0.5");
		assert_eq!(stored_text(&json!("a<i>b</i>")), "ab");
	}
}
