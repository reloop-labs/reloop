//! Request and response bodies shared by every group: `model/mail.model.ts`
//! (`MailModel`) and `types/mail.type.ts`.
//!
//! These are the shapes after validation. The TypeBox rules (patterns,
//! `maxItems`, lengths, the `from` pattern, tag and variable-key patterns)
//! are enforced by `pipeline::validate`, which deserializes the
//! raw JSON with `serde_path_to_error` and returns 422s. Field order matches
//! the TS schema, so re-serializing a body (audit `requestBody`, resend)
//! keeps the TS key order.

use serde::{
	Deserialize, Deserializer, Serialize, Serializer,
	de::{MapAccess, Visitor},
	ser::SerializeMap,
};
use serde_json::{Map, Value};
use utoipa::ToSchema;

/// `t.Union([t.String(), t.Array(t.String())])`: one address or a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum OneOrMany {
	One(String),
	Many(Vec<String>),
}

impl OneOrMany {
	/// `Array.isArray(v) ? v : [v]`.
	pub fn to_vec(&self) -> Vec<String> {
		match self {
			Self::One(value) => vec![value.clone()],
			Self::Many(values) => values.clone(),
		}
	}

	pub fn as_slice(&self) -> &[String] {
		match self {
			Self::One(value) => std::slice::from_ref(value),
			Self::Many(values) => values,
		}
	}

	pub fn len(&self) -> usize {
		self.as_slice().len()
	}

	/// The TS idiom `list.length === 1 ? list[0] : list` (suppression
	/// filtering keeps a single address a string).
	pub fn from_list(mut list: Vec<String>) -> Self {
		if list.len() == 1 {
			Self::One(list.remove(0))
		} else {
			Self::Many(list)
		}
	}
}

/// `toArray(value)`: `undefined` → `[]`.
pub fn to_list(value: Option<&OneOrMany>) -> Vec<String> {
	value.map(OneOrMany::to_vec).unwrap_or_default()
}

/// `countEmailRecipients` (`lib/count-recipients.ts`): billable recipients,
/// counted the same way finalize and the credits reservation count them.
pub fn count_email_recipients(
	to: &OneOrMany,
	cc: Option<&OneOrMany>,
	bcc: Option<&OneOrMany>,
) -> i64 {
	// `body.cc ? ... : []`: an empty string is falsy (`to` is not checked).
	let falsy_or_len = |value: Option<&OneOrMany>| match value {
		None => 0,
		Some(OneOrMany::One(s)) if s.is_empty() => 0,
		Some(value) => value.len(),
	};
	(to.len() + falsy_or_len(cc) + falsy_or_len(bcc)) as i64
}

/// A JS array index: a canonical integer below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
	let n: u32 = key.parse().ok()?;
	(n < u32::MAX && n.to_string() == key).then_some(n)
}

/// `t.Record(t.String(), t.String())` with the JS object's key order kept
/// (custom headers are written in that order).
#[derive(Debug, Clone, Default, PartialEq, Eq, ToSchema)]
#[schema(value_type = Object)]
pub struct HeaderMap(pub Vec<(String, String)>);

impl HeaderMap {
	pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
		self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
	}

	/// `{ ...this, [name]: value }`: an existing name keeps its position. A
	/// new array-index name (`"0"`, `"42"`) goes among the leading index
	/// names in ascending order, as JS orders an object's keys.
	pub fn set(&mut self, name: &str, value: String) {
		match self.0.iter_mut().find(|(k, _)| k == name) {
			Some(entry) => entry.1 = value,
			None => {
				let at = match array_index(name) {
					Some(n) => self
						.0
						.iter()
						.position(|(k, _)| array_index(k).is_none_or(|m| m > n))
						.unwrap_or(self.0.len()),
					None => self.0.len(),
				};
				self.0.insert(at, (name.to_string(), value));
			}
		}
	}

	pub fn get(&self, name: &str) -> Option<&str> {
		self.0
			.iter()
			.find(|(k, _)| k == name)
			.map(|(_, v)| v.as_str())
	}
}

impl Serialize for HeaderMap {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		let mut map = serializer.serialize_map(Some(self.0.len()))?;
		for (k, v) in &self.0 {
			map.serialize_entry(k, v)?;
		}
		map.end()
	}
}

impl<'de> Deserialize<'de> for HeaderMap {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		struct V;
		impl<'de> Visitor<'de> for V {
			type Value = HeaderMap;
			fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
				f.write_str("an object of string values")
			}
			fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<HeaderMap, A::Error> {
				let mut out = HeaderMap::default();
				while let Some((k, v)) = access.next_entry::<String, String>()? {
					// A repeated JSON key: the last value wins, in the first
					// key's position (`JSON.parse`).
					out.set(&k, v);
				}
				Ok(out)
			}
		}
		deserializer.deserialize_map(V)
	}
}

/// One item of `attachments`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AttachmentInput {
	/// `t.Union([t.String(), t.Unknown()])`: base64 or text; anything else
	/// is rejected when the attachment is materialized.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<Object>)]
	pub content: Option<Value>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub filename: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub path: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub content_type: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub content_id: Option<String>,
}

/// One item of `tags`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Tag {
	pub name: String,
	pub value: String,
}

/// `template`: by id or slug, with variables (string or number values).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TemplateRef {
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub slug: Option<String>,
	/// Key order kept (`serde_json` `preserve_order`).
	#[serde(default, skip_serializing_if = "Option::is_none")]
	#[schema(value_type = Option<Object>)]
	pub variables: Option<Map<String, Value>>,
}

/// `MailModel.sendEmailBody`, field order as in the TS schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SendEmailBody {
	pub from: String,
	pub to: OneOrMany,
	pub subject: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub cc: Option<OneOrMany>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub bcc: Option<OneOrMany>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub text: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub html: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub reply_to: Option<OneOrMany>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub scheduled_at: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub headers: Option<HeaderMap>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub channel_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub attachments: Option<Vec<AttachmentInput>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub tags: Option<Vec<Tag>>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub template: Option<TemplateRef>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub thread_id: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub idempotency_key: Option<String>,
}

impl SendEmailBody {
	/// `countEmailRecipients(body)`.
	pub fn recipient_count(&self) -> i64 {
		count_email_recipients(&self.to, self.cc.as_ref(), self.bcc.as_ref())
	}
}

/// `MailModel.sendEmailResponse` (field order as finalize builds it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendEmailResponse {
	/// Whether the email was sent successfully
	pub success: bool,
	/// Unique message ID
	pub message_id: String,
	/// Email status
	pub status: String,
	/// Timestamp when email was sent
	pub timestamp: String,
	/// Email log database ID
	pub id: String,
}

/// One accepted email of a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BatchItem {
	/// 0-based position of the email in the request array
	pub index: usize,
	/// Email log database ID
	pub id: String,
	/// Unique message ID
	pub message_id: String,
	/// Email status
	pub status: String,
}

/// `MailModel.batchItemError` / `lib/batch.ts` `BatchItemError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BatchItemError {
	/// 0-based position of the email in the request array
	pub index: usize,
	/// Why this email was not sent
	pub message: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub why: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub fix: Option<String>,
	/// HTTP status a single send would return
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub status: Option<u16>,
}

/// `MailModel.sendBatchResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SendBatchResponse {
	/// Emails that were accepted, in request order
	pub data: Vec<BatchItem>,
	/// Emails that were not sent. Empty when every email was accepted.
	pub errors: Vec<BatchItemError>,
}

/// The `domain` row the pipeline loads in step 2 (`currentDomain`): the
/// columns any later step reads. Select with [`SENDING_DOMAIN_COLUMNS`].
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct SendingDomain {
	pub id: String,
	pub domain: String,
	pub organization_id: String,
	/// `domain_status` enum as text (`pending`, `active`, ...).
	pub status: String,
	pub system_verified: bool,
	pub tracking_subdomain: String,
	pub is_click_tracking_enabled: bool,
	pub is_open_tracking_enabled: bool,
	/// `tls_mode` enum as text: `opportunistic` or `enforced`.
	pub tls: String,
	/// Bring-your-own SMTP relay.
	pub smtp_provider_id: Option<String>,
	pub is_tracking_domain: bool,
	pub is_sending_email_enabled: bool,
	pub created_at: chrono::NaiveDateTime,
	pub registered_at: Option<chrono::NaiveDateTime>,
	pub daily_cap_override: Option<i32>,
}

/// `SELECT` list for [`SendingDomain`] (enums cast to text).
pub const SENDING_DOMAIN_COLUMNS: &str = "id, domain, organization_id, status::text AS status, \
	system_verified, tracking_subdomain, is_click_tracking_enabled, is_open_tracking_enabled, \
	tls::text AS tls, smtp_provider_id, is_tracking_domain, is_sending_email_enabled, created_at, \
	registered_at, daily_cap_override";

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn one(s: &str) -> OneOrMany {
		OneOrMany::One(s.into())
	}

	/// The inject headers of `{"X-Org-ID": ..., ...{"b": .., "1": .., "0": ..}}`
	/// in Bun: index names first, ascending.
	#[test]
	fn header_maps_order_keys_like_js_objects() {
		let mut headers = HeaderMap(vec![("X-Org-ID".into(), "o".into())]);
		for (name, value) in [
			("b", "1"),
			("1", "y"),
			("0", "x"),
			("01", "z"),
			("4294967295", "w"),
		] {
			headers.set(name, value.into());
		}
		headers.set("1", "y2".into());
		let names: Vec<&str> = headers.iter().map(|(k, _)| k).collect();
		assert_eq!(names, ["0", "1", "X-Org-ID", "b", "01", "4294967295"]);
		assert_eq!(headers.get("1"), Some("y2"));
		let parsed: HeaderMap = serde_json::from_value(json!({"b": "1", "2": "x"})).unwrap();
		assert_eq!(
			parsed.iter().map(|(k, _)| k).collect::<Vec<_>>(),
			["2", "b"]
		);
	}

	fn many(items: &[&str]) -> OneOrMany {
		OneOrMany::Many(items.iter().map(|s| s.to_string()).collect())
	}

	/// `test/credits-gate.test.ts`: `countEmailRecipients`.
	#[test]
	fn counts_to_cc_and_bcc() {
		assert_eq!(
			count_email_recipients(
				&many(&["a@example.com", "b@example.com"]),
				Some(&many(&["c@example.com"])),
				Some(&many(&["d@example.com", "e@example.com"])),
			),
			5
		);
		assert_eq!(
			count_email_recipients(
				&one("solo@example.com"),
				Some(&one("cc@example.com")),
				Some(&one("bcc@example.com")),
			),
			3
		);
		assert_eq!(
			count_email_recipients(&one("solo@example.com"), None, None),
			1
		);
	}

	/// `body.cc ? ... : []`: `cc: ""` / `bcc: ""` count nothing.
	#[test]
	fn empty_string_cc_and_bcc_count_zero() {
		assert_eq!(
			count_email_recipients(&one("x@gmail.com"), Some(&one("")), Some(&one(""))),
			1
		);
		assert_eq!(
			count_email_recipients(&one("x@gmail.com"), Some(&many(&[""])), None),
			2
		);
	}

	#[test]
	fn body_round_trips_in_schema_order() {
		let raw = json!({
			"subject": "Hi",
			"from": "a@b.com",
			"to": ["x@y.com"],
			"headers": {"X-B": "2", "X-A": "1"},
			"template": {"slug": "w", "variables": {"b": 1, "a": "x"}},
		});
		let body: SendEmailBody = serde_json::from_value(raw).unwrap();
		assert_eq!(
			body.headers.as_ref().unwrap().0,
			vec![("X-B".into(), "2".into()), ("X-A".into(), "1".into())]
		);
		let out = serde_json::to_string(&body).unwrap();
		assert_eq!(
			out,
			r#"{"from":"a@b.com","to":["x@y.com"],"subject":"Hi","headers":{"X-B":"2","X-A":"1"},"template":{"slug":"w","variables":{"b":1,"a":"x"}}}"#
		);
	}

	#[test]
	fn response_field_names_match_ts() {
		let r = SendEmailResponse {
			success: true,
			message_id: "m".into(),
			status: "sent".into(),
			timestamp: "t".into(),
			id: "i".into(),
		};
		assert_eq!(
			serde_json::to_string(&r).unwrap(),
			r#"{"success":true,"messageId":"m","status":"sent","timestamp":"t","id":"i"}"#
		);
	}
}
