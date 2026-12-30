//! Request checks for the contact routes, the TypeBox schemas of
//! `model/contact.model.ts`. Unknown fields are ignored, as Elysia did.

use std::sync::LazyLock;

use regex::Regex;
use reloop_service::{ApiResult, email_address::js_length};
use serde_json::{Map, Value};

use super::{
	consent::STATUSES,
	shared::{
		Len, Problems, QueryParams, body_object, check_offset, opt_email, opt_enum, opt_string,
		query_cursor, query_search, query_whole_number, req_enum,
	},
};

/// Input bounds: unbounded bodies let one request bloat the org's data.
pub const MAX_PROPERTIES_PER_CONTACT: usize = 100;
pub const MAX_PROPERTY_VALUE_LENGTH: usize = 4096;
pub const MAX_IDS_PER_REQUEST: usize = 100;
pub const MAX_CONTACTS_PER_IMPORT: usize = 200;
pub const NAME_MAX_LENGTH: usize = 255;
pub const EMAIL_MAX_LENGTH: usize = 255;
/// Ids in bodies (`groupIds`, `channels[].channelId`, `contact_id`).
const ID_MAX_LENGTH: usize = 255;

const SUBSCRIPTIONS: [&str; 2] = ["opt_in", "opt_out"];

/// Property keys on create (`^[a-z0-9_]+$`) and update (`^[a-z_]+$`).
static CREATE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9_]+$").unwrap());
static UPDATE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z_]+$").unwrap());

#[derive(Debug, Clone, PartialEq)]
pub struct ChannelInput {
	pub channel_id: String,
	pub subscription: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateContact {
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: Option<&'static str>,
	pub properties: Option<Map<String, Value>>,
	pub group_ids: Option<Vec<String>>,
	pub channels: Option<Vec<ChannelInput>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateContact {
	pub email: Option<String>,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: Option<&'static str>,
	pub properties: Option<Map<String, Value>>,
}

fn names(problems: &mut Problems, map: &Map<String, Value>) -> (Option<String>, Option<String>) {
	let len = Len::max(NAME_MAX_LENGTH);
	(
		opt_string(problems, map, "firstName", len),
		opt_string(problems, map, "lastName", len),
	)
}

fn properties(
	problems: &mut Problems,
	map: &Map<String, Value>,
	key: &Regex,
) -> Option<Map<String, Value>> {
	let value = map.get("properties")?;
	let Value::Object(properties) = value else {
		problems.add("/properties", "must be an object");
		return None;
	};
	let before = problems.len();
	if properties.len() > MAX_PROPERTIES_PER_CONTACT {
		problems.add(
			"/properties",
			format!("must have at most {MAX_PROPERTIES_PER_CONTACT} properties"),
		);
	}
	for (name, value) in properties {
		let path = format!("/properties/{name}");
		if !key.is_match(name) {
			problems.add(
				path.clone(),
				format!("property names must match {}", key.as_str()),
			);
		}
		match value {
			Value::Number(_) => {}
			Value::String(text) if js_length(text) <= MAX_PROPERTY_VALUE_LENGTH => {}
			Value::String(_) => problems.add(
				path,
				format!("must be at most {MAX_PROPERTY_VALUE_LENGTH} characters"),
			),
			_ => problems.add(path, "must be a string or a number"),
		}
	}
	(problems.len() == before).then(|| properties.clone())
}

fn bounded_id(problems: &mut Problems, path: String, value: &Value) -> Option<String> {
	match value {
		Value::String(id) if js_length(id) <= ID_MAX_LENGTH => Some(id.clone()),
		Value::String(_) => {
			problems.add(path, format!("must be at most {ID_MAX_LENGTH} characters"));
			None
		}
		_ => {
			problems.add(path, "must be a string");
			None
		}
	}
}

fn group_ids(problems: &mut Problems, map: &Map<String, Value>) -> Option<Vec<String>> {
	let value = map.get("groupIds")?;
	let Value::Array(items) = value else {
		problems.add("/groupIds", "must be an array");
		return None;
	};
	if items.len() > MAX_IDS_PER_REQUEST {
		problems.add(
			"/groupIds",
			format!("must have at most {MAX_IDS_PER_REQUEST} items"),
		);
		return None;
	}
	let ids: Vec<Option<String>> = items
		.iter()
		.enumerate()
		.map(|(i, item)| bounded_id(problems, format!("/groupIds/{i}"), item))
		.collect();
	ids.into_iter().collect()
}

fn channels(problems: &mut Problems, map: &Map<String, Value>) -> Option<Vec<ChannelInput>> {
	let value = map.get("channels")?;
	let Value::Array(items) = value else {
		problems.add("/channels", "must be an array");
		return None;
	};
	if items.len() > MAX_IDS_PER_REQUEST {
		problems.add(
			"/channels",
			format!("must have at most {MAX_IDS_PER_REQUEST} items"),
		);
		return None;
	}
	let mut out = Vec::with_capacity(items.len());
	let mut ok = true;
	for (i, item) in items.iter().enumerate() {
		let Value::Object(entry) = item else {
			problems.add(format!("/channels/{i}"), "must be an object");
			ok = false;
			continue;
		};
		let channel_id = match entry.get("channelId") {
			Some(id) => bounded_id(problems, format!("/channels/{i}/channelId"), id),
			None => {
				problems.add(format!("/channels/{i}/channelId"), "is required");
				None
			}
		};
		let subscription = match entry.get("subscription").and_then(Value::as_str) {
			Some(s) => SUBSCRIPTIONS.iter().find(|a| **a == s).copied(),
			None => None,
		};
		if subscription.is_none() {
			problems.add(
				format!("/channels/{i}/subscription"),
				"must be one of: opt_in, opt_out",
			);
		}
		match (channel_id, subscription) {
			(Some(channel_id), Some(subscription)) => out.push(ChannelInput {
				channel_id,
				subscription,
			}),
			_ => ok = false,
		}
	}
	ok.then_some(out)
}

/// `POST /create`.
pub fn create_body(body: Option<&Value>) -> ApiResult<CreateContact> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let email = if map.contains_key("email") {
		opt_email(&mut problems, map, "email", Some(EMAIL_MAX_LENGTH))
	} else {
		problems.add("/email", "is required");
		None
	};
	let (first_name, last_name) = names(&mut problems, map);
	let status = opt_enum(&mut problems, map, "status", &STATUSES);
	let properties = properties(&mut problems, map, &CREATE_KEY);
	let group_ids = group_ids(&mut problems, map);
	let channels = channels(&mut problems, map);
	let input = CreateContact {
		email: email.unwrap_or_default(),
		first_name,
		last_name,
		status,
		properties,
		group_ids,
		channels,
	};
	problems.finish("body", input)
}

/// `POST /import`. The contacts are checked one by one with [`create_body`],
/// so that one bad contact does not refuse the rest.
pub fn import_body(body: Option<&Value>) -> ApiResult<&[Value]> {
	let map = body_object(body)?;
	let contacts = match map.get("contacts") {
		Some(Value::Array(items)) => items.as_slice(),
		_ => &[],
	};
	let mut problems = Problems::default();
	if contacts.is_empty() || contacts.len() > MAX_CONTACTS_PER_IMPORT {
		problems.add(
			"/contacts",
			format!("must be an array of 1 to {MAX_CONTACTS_PER_IMPORT} contacts"),
		);
	}
	problems.finish("body", contacts)
}

/// `PATCH /{contact_id}`.
pub fn update_body(body: Option<&Value>) -> ApiResult<UpdateContact> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let email = opt_email(&mut problems, map, "email", Some(EMAIL_MAX_LENGTH));
	let (first_name, last_name) = names(&mut problems, map);
	let status = opt_enum(&mut problems, map, "status", &STATUSES);
	let properties = properties(&mut problems, map, &UPDATE_KEY);
	problems.finish(
		"body",
		UpdateContact {
			email,
			first_name,
			last_name,
			status,
			properties,
		},
	)
}

/// `{contact_id?, email?}` of the channel and group membership routes.
#[derive(Debug, Clone, PartialEq)]
pub struct ContactRef {
	pub contact_id: Option<String>,
	pub email: Option<String>,
}

impl ContactRef {
	/// `contact_id || email`: an empty string counts as absent.
	pub fn is_empty(&self) -> bool {
		self.contact_id.as_deref().is_none_or(str::is_empty)
			&& self.email.as_deref().is_none_or(str::is_empty)
	}
}

fn contact_ref(problems: &mut Problems, map: &Map<String, Value>) -> ContactRef {
	ContactRef {
		contact_id: map
			.get("contact_id")
			.and_then(|v| bounded_id(problems, "/contact_id".into(), v)),
		email: opt_email(problems, map, "email", None),
	}
}

/// `POST /channel/{channel_id}`: `subscription` defaults to `opt_in`.
pub fn add_to_channel_body(body: Option<&Value>) -> ApiResult<(ContactRef, &'static str)> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let reference = contact_ref(&mut problems, map);
	let subscription = opt_enum(&mut problems, map, "subscription", &SUBSCRIPTIONS);
	problems.finish("body", (reference, subscription.unwrap_or("opt_in")))
}

/// `PATCH /channel/{channel_id}`: `subscription` is required.
pub fn update_channel_body(body: Option<&Value>) -> ApiResult<(ContactRef, &'static str)> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let reference = contact_ref(&mut problems, map);
	let subscription = req_enum(&mut problems, map, "subscription", &SUBSCRIPTIONS);
	problems.finish("body", (reference, subscription.unwrap_or("opt_in")))
}

/// `POST` / `DELETE /group/{group_id}`.
pub fn group_membership_body(body: Option<&Value>) -> ApiResult<ContactRef> {
	let map = body_object(body)?;
	let mut problems = Problems::default();
	let reference = contact_ref(&mut problems, map);
	problems.finish("body", reference)
}

/// `GET /list` and `GET /v1/groups/{id}/contacts` (`contactQuery`).
#[derive(Debug, Clone, PartialEq)]
pub struct ContactQuery {
	pub cursor: Option<String>,
	pub page: i64,
	pub limit: i64,
	pub search: Option<String>,
	/// De-duplicated, in request order (`parseStatusFilter`).
	pub statuses: Vec<&'static str>,
	pub channel_id: Option<String>,
	pub suppressed: bool,
}

pub fn contact_query(query: &QueryParams) -> ApiResult<ContactQuery> {
	let mut problems = Problems::default();
	let page = query_whole_number(&mut problems, query, "page", 1, None, 1);
	let limit = query_whole_number(&mut problems, query, "limit", 1, Some(100), 100);
	let cursor = query_cursor(&mut problems, query);
	let search = query_search(&mut problems, query);
	let mut statuses = Vec::new();
	if let Some(raw) = query.get("status") {
		let parts: Vec<&str> = raw.split(',').collect();
		let valid = parts.iter().all(|p| STATUSES.contains(p));
		if !valid {
			problems.add(
				"/status",
				"must be subscribed, unsubscribed or blocked, or several of them comma-separated",
			);
		} else {
			for part in parts {
				let status = STATUSES.iter().find(|s| **s == part).copied();
				if let Some(status) = status
					&& !statuses.contains(&status)
				{
					statuses.push(status);
				}
			}
		}
	}
	let channel_id = match query.get("channelId") {
		Some(id) if js_length(id) > ID_MAX_LENGTH => {
			problems.add(
				"/channelId",
				format!("must be at most {ID_MAX_LENGTH} characters"),
			);
			None
		}
		// `query.channelId ? ... : undefined`
		Some(id) if !id.is_empty() => Some(id.to_string()),
		_ => None,
	};
	let suppressed = match query.get("suppressed") {
		None => false,
		Some("true") => true,
		Some("false") => false,
		Some(_) => {
			problems.add("/suppressed", "must be true or false");
			false
		}
	};
	if cursor.is_none() {
		check_offset(&mut problems, page, limit);
	}
	problems.finish(
		"query",
		ContactQuery {
			cursor,
			page,
			limit,
			search,
			statuses,
			channel_id,
			suppressed,
		},
	)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn paths(error: reloop_service::ApiError) -> Vec<String> {
		assert_eq!(error.status.as_u16(), 422);
		error
			.body
			.errors
			.unwrap()
			.into_iter()
			.map(|e| e.path)
			.collect()
	}

	#[test]
	fn create_accepts_the_documented_body() {
		let input = create_body(Some(&json!({
			"email": "John.Doe@Example.com",
			"firstName": "John",
			"status": "blocked",
			"properties": {"company_1": "Reloop", "seats": 3},
			"groupIds": ["grp_1"],
			"channels": [{"channelId": "chn_1", "subscription": "opt_out"}],
			"ignored": true,
		})))
		.unwrap();
		assert_eq!(input.email, "John.Doe@Example.com");
		assert_eq!(input.status, Some("blocked"));
		assert_eq!(input.properties.unwrap().len(), 2);
		assert_eq!(input.group_ids.unwrap(), ["grp_1"]);
		assert_eq!(
			input.channels.unwrap(),
			[ChannelInput {
				channel_id: "chn_1".into(),
				subscription: "opt_out"
			}]
		);
	}

	#[test]
	fn create_rejects_bad_fields() {
		assert_eq!(
			paths(create_body(Some(&json!({}))).unwrap_err()),
			["/email"]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"email": "not-an-email"}))).unwrap_err()),
			["/email"]
		);
		assert_eq!(
			paths(create_body(Some(&json!({"email": "a b@c.de"}))).unwrap_err()),
			["/email"]
		);
		let long = format!("{}@example.com", "a".repeat(250));
		assert_eq!(
			paths(create_body(Some(&json!({"email": long}))).unwrap_err()),
			["/email"]
		);
		assert_eq!(
			paths(
				create_body(Some(&json!({
					"email": "a@b.co",
					"firstName": null,
					"status": "gone",
					"properties": {"Bad": "x", "ok": true},
					"groupIds": "grp_1",
					"channels": [{"channelId": "c"}],
				})))
				.unwrap_err()
			),
			[
				"/firstName",
				"/status",
				"/properties/Bad",
				"/properties/ok",
				"/groupIds",
				"/channels/0/subscription"
			]
		);
		let many: Map<String, Value> = (0..101).map(|i| (format!("p{i}"), json!(i))).collect();
		assert_eq!(
			paths(create_body(Some(&json!({"email": "a@b.co", "properties": many}))).unwrap_err()),
			["/properties"]
		);
		let ids: Vec<String> = (0..101).map(|i| i.to_string()).collect();
		assert_eq!(
			paths(create_body(Some(&json!({"email": "a@b.co", "groupIds": ids}))).unwrap_err()),
			["/groupIds"]
		);
		assert_eq!(
			paths(
				create_body(Some(
					&json!({"email": "a@b.co", "properties": {"x": "v".repeat(4097)}})
				))
				.unwrap_err()
			),
			["/properties/x"]
		);
	}

	#[test]
	fn update_property_keys_are_letters_and_underscores() {
		assert!(update_body(Some(&json!({"properties": {"a_b": 1}}))).is_ok());
		assert_eq!(
			paths(update_body(Some(&json!({"properties": {"a1": 1}}))).unwrap_err()),
			["/properties/a1"]
		);
		assert_eq!(update_body(Some(&json!({}))).unwrap().email, None);
	}

	#[test]
	fn membership_bodies() {
		let (reference, subscription) =
			add_to_channel_body(Some(&json!({"email": "a@b.co"}))).unwrap();
		assert_eq!(reference.email.as_deref(), Some("a@b.co"));
		assert_eq!(subscription, "opt_in");
		assert!(add_to_channel_body(Some(&json!({}))).unwrap().0.is_empty());
		assert_eq!(
			paths(update_channel_body(Some(&json!({"contact_id": "con_1"}))).unwrap_err()),
			["/subscription"]
		);
		assert!(
			group_membership_body(Some(&json!({"contact_id": ""})))
				.unwrap()
				.is_empty()
		);
	}

	fn query(pairs: &[(&str, &str)]) -> ApiResult<ContactQuery> {
		contact_query(&QueryParams::new(
			pairs
				.iter()
				.map(|(k, v)| (k.to_string(), v.to_string()))
				.collect(),
		))
	}

	#[test]
	fn list_query() {
		let parsed = query(&[]).unwrap();
		assert_eq!(
			(parsed.page, parsed.limit, parsed.suppressed),
			(1, 100, false)
		);
		let parsed = query(&[
			("status", "blocked,subscribed,blocked"),
			("suppressed", "true"),
			("search", "a_b"),
		])
		.unwrap();
		assert_eq!(parsed.statuses, ["blocked", "subscribed"]);
		assert!(parsed.suppressed);
		assert_eq!(
			paths(
				query(&[
					("page", "0"),
					("limit", "101"),
					("status", "subscribed,"),
					("suppressed", "yes")
				])
				.unwrap_err()
			),
			["/page", "/limit", "/status", "/suppressed"]
		);
		assert_eq!(paths(query(&[("page", "1002")]).unwrap_err()), ["/page"]);
		assert!(query(&[("page", "1002"), ("cursor", "x")]).is_ok());
	}
}
