//! `lib/outbound-attachments.ts`: `mapEmailLogAttachments`, the attachment
//! list of an `email_log.attachments` JSON value.

use serde::Serialize;
use serde_json::{Number, Value};
use utoipa::ToSchema;

/// `OutboundAttachment`, in the TS build order (which is also the order of
/// the `GET /v1/messages/sent` attachment schema).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutboundAttachment {
	pub id: String,
	pub filename: String,
	pub content_type: String,
	/// The stored JSON number as is (`1200` stays `1200`, not `1200.0`).
	#[schema(value_type = f64)]
	pub size: Number,
	pub storage_path: String,
	pub content_disposition: Option<String>,
	pub content_id: Option<String>,
}

/// `typeof att[key] === "string" && att[key]`: a non-empty string.
fn non_empty<'a>(att: Option<&'a serde_json::Map<String, Value>>, key: &str) -> Option<&'a str> {
	att?.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// `typeof att[key] === "string"`: any string, empty included.
fn string<'a>(att: Option<&'a serde_json::Map<String, Value>>, key: &str) -> Option<&'a str> {
	att?.get(key)?.as_str()
}

/// `mapEmailLogAttachments`: anything that is not an array is `[]`; entries
/// that are not objects (`null`, numbers, strings, booleans) are skipped.
/// Arrays count as objects in JS (`typeof [] === "object"`), so an array
/// entry becomes an attachment with every default.
pub fn map_email_log_attachments(value: Option<&Value>) -> Vec<OutboundAttachment> {
	let Some(Value::Array(items)) = value else {
		return Vec::new();
	};
	let mut out: Vec<OutboundAttachment> = Vec::new();
	for raw in items {
		let att = match raw {
			Value::Object(map) => Some(map),
			Value::Array(_) => None,
			_ => continue,
		};
		let filename = non_empty(att, "filename")
			.or_else(|| non_empty(att, "name"))
			.unwrap_or("attachment")
			.to_string();
		let storage_path = non_empty(att, "storagePath")
			.or_else(|| non_empty(att, "path"))
			.unwrap_or("")
			.to_string();
		let id = match string(att, "id") {
			Some(id) => id.to_string(),
			None => format!("outatt_{}", out.len()),
		};
		let content_type = non_empty(att, "contentType")
			.or_else(|| non_empty(att, "content_type"))
			.unwrap_or("application/octet-stream")
			.to_string();
		let size = match att.and_then(|a| a.get("size")) {
			Some(Value::Number(n)) => n.clone(),
			_ => Number::from(0),
		};
		let content_disposition = Some(
			string(att, "contentDisposition")
				.unwrap_or("attachment")
				.to_string(),
		);
		let content_id = non_empty(att, "contentId")
			.or_else(|| non_empty(att, "content_id"))
			.map(str::to_string);
		out.push(OutboundAttachment {
			id,
			filename,
			content_type,
			size,
			storage_path,
			content_disposition,
			content_id,
		});
	}
	out
}

#[cfg(test)]
mod tests {
	//! `lib/outbound-attachments.test.ts`.
	use serde_json::json;

	use super::*;

	#[test]
	fn normalizes_stored_outbound_metadata() {
		let stored = json!([{
			"id": "outatt_1",
			"filename": "photo.png",
			"contentType": "image/png",
			"size": 1200,
			"storagePath": "uploads/2026/08/photo.png",
			"contentDisposition": "attachment",
			"contentId": null,
		}]);
		let out = map_email_log_attachments(Some(&stored));
		assert_eq!(
			serde_json::to_value(&out).unwrap(),
			json!([{
				"id": "outatt_1",
				"filename": "photo.png",
				"contentType": "image/png",
				"size": 1200,
				"storagePath": "uploads/2026/08/photo.png",
				"contentDisposition": "attachment",
				"contentId": null,
			}])
		);
		assert_eq!(
			serde_json::to_string(&out[0].size).unwrap(),
			"1200",
			"integers stay integers"
		);
	}

	#[test]
	fn returns_empty_for_missing_values() {
		assert!(map_email_log_attachments(Some(&Value::Null)).is_empty());
		assert!(map_email_log_attachments(None).is_empty());
	}

	#[test]
	fn falls_back_like_the_typescript_helper() {
		let stored = json!([
			null,
			"x",
			{ "name": "a.txt", "path": "uploads/a.txt", "content_type": "text/plain", "content_id": "cid1", "size": "9" },
			{ "id": "", "filename": "", "contentDisposition": "" },
			[],
		]);
		let out = map_email_log_attachments(Some(&stored));
		assert_eq!(
			serde_json::to_value(&out).unwrap(),
			json!([
				{
					"id": "outatt_0",
					"filename": "a.txt",
					"contentType": "text/plain",
					"size": 0,
					"storagePath": "uploads/a.txt",
					"contentDisposition": "attachment",
					"contentId": "cid1",
				},
				{
					"id": "",
					"filename": "attachment",
					"contentType": "application/octet-stream",
					"size": 0,
					"storagePath": "",
					"contentDisposition": "",
					"contentId": null,
				},
				{
					"id": "outatt_2",
					"filename": "attachment",
					"contentType": "application/octet-stream",
					"size": 0,
					"storagePath": "",
					"contentDisposition": "attachment",
					"contentId": null,
				},
			])
		);
	}
}
