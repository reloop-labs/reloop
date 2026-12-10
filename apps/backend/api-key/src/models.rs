//! Database rows, request bodies and response bodies.
//!
//! Response field names, their order, and null versus omitted are part of
//! the public API (the TypeScript service defined them); keep them stable.

use chrono::{NaiveDateTime, SecondsFormat};
use serde::{Deserialize, Deserializer, Serialize};
use utoipa::{
	IntoParams, ToSchema,
	openapi::{ObjectBuilder, Type, extensions::Extensions},
};

/// Webhook event ids returned as `event`; shared with `@reloop/webhook-events`.
pub mod event {
	pub const CREATE: &str = "api-key.create";
	pub const GET: &str = "api-key.get";
	pub const LIST: &str = "api-key.list";
	pub const UPDATE: &str = "api-key.update";
	pub const DELETE: &str = "api-key.delete";
}

/// Every response's `object`.
pub const OBJECT: &str = "api_key";

/// The schema of `object`: the string constant [`OBJECT`] (`const`, as the
/// TypeScript service's `t.Literal` documented it).
fn object_schema() -> ObjectBuilder {
	ObjectBuilder::new()
		.schema_type(Type::String)
		.extensions(Some(Extensions::from_iter([("const", OBJECT)])))
}

/// `schema_with` replaces the field's doc comment, so the list's `object`
/// description is set here.
fn list_object_schema() -> ObjectBuilder {
	object_schema().description(Some("Object type, always 'api_key'"))
}

/// A row of the `apikey` table (the columns this service reads).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ApiKeyRow {
	pub id: String,
	pub name: Option<String>,
	pub start: Option<String>,
	pub prefix: Option<String>,
	/// SHA-256 of the secret, never the secret itself.
	pub key: String,
	pub refill_interval: Option<i32>,
	pub refill_amount: Option<i32>,
	pub last_refill_at: Option<NaiveDateTime>,
	pub enabled: bool,
	pub rate_limit_enabled: bool,
	pub rate_limit_time_window: i32,
	pub rate_limit_max: i32,
	pub request_count: i32,
	pub remaining: Option<i32>,
	pub last_request: Option<NaiveDateTime>,
	pub expires_at: Option<NaiveDateTime>,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
	pub permissions: Option<String>,
	pub metadata: Option<String>,
	pub deleted_at: Option<NaiveDateTime>,
}

/// The user who created a key.
#[derive(Debug, Clone)]
pub struct Creator {
	pub id: String,
	pub name: Option<String>,
	pub image: Option<String>,
	pub email: String,
}

/// An `apikey` row left-joined with its `user`.
#[derive(Debug, sqlx::FromRow)]
pub struct ApiKeyWithCreatorRow {
	#[sqlx(flatten)]
	pub key: ApiKeyRow,
	pub creator_id: Option<String>,
	pub creator_name: Option<String>,
	pub creator_image: Option<String>,
	pub creator_email: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApiKeyWithCreator {
	pub row: ApiKeyRow,
	pub creator: Option<Creator>,
}

impl From<ApiKeyWithCreatorRow> for ApiKeyWithCreator {
	fn from(joined: ApiKeyWithCreatorRow) -> Self {
		let creator = match (joined.creator_id, joined.creator_email) {
			(Some(id), Some(email)) => Some(Creator {
				id,
				name: joined.creator_name,
				image: joined.creator_image,
				email,
			}),
			_ => None,
		};
		Self {
			row: joined.key,
			creator,
		}
	}
}

// One access restriction as returned to clients. (Response and body structs
// use `//` comments: a doc comment would become a public OpenAPI
// description, which the TypeScript document did not have.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ScopeView {
	pub domain_id: String,
	/// Domain name
	pub domain: String,
	/// Exact address, or null for every address on the domain
	#[schema(required = true)]
	pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct CreatedBy {
	/// User ID
	pub id: String,
	/// User name
	#[schema(required = true)]
	pub name: Option<String>,
	/// User avatar
	#[schema(required = true)]
	pub image: Option<String>,
	/// User email
	pub email: String,
}

// An API key without its secret.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyResponse {
	/// Unique API key identifier
	pub id: String,
	/// Name for the API key
	#[schema(required = true)]
	pub name: Option<String>,
	/// Start of the API key (for display)
	#[schema(required = true)]
	pub start: Option<String>,
	/// API key prefix
	#[schema(required = true)]
	pub prefix: Option<String>,
	/// Refill interval in milliseconds
	#[schema(required = true)]
	pub refill_interval: Option<i32>,
	/// Amount to refill per interval
	#[schema(required = true)]
	pub refill_amount: Option<i32>,
	/// Last refill timestamp
	#[schema(required = true)]
	pub last_refill_at: Option<String>,
	/// Whether the API key is enabled
	pub enabled: bool,
	/// Whether rate limiting is enabled
	pub rate_limit_enabled: bool,
	/// Rate limit time window in milliseconds
	pub rate_limit_time_window: i32,
	/// Maximum requests per time window
	pub rate_limit_max: i32,
	/// Total request count
	pub request_count: i32,
	/// Remaining requests
	#[schema(required = true)]
	pub remaining: Option<i32>,
	/// Last request timestamp
	#[schema(required = true)]
	pub last_request: Option<String>,
	/// Expiration date
	#[schema(required = true)]
	pub expires_at: Option<String>,
	/// Creation timestamp
	pub created_at: String,
	/// Last update timestamp
	pub updated_at: String,
	/// Comma-separated permissions
	#[schema(required = true)]
	pub permissions: Option<String>,
	/// Access restrictions; empty means full access
	pub scope: Vec<ScopeView>,
	/// JSON metadata string
	#[schema(required = true)]
	pub metadata: Option<String>,
	/// Omitted when the creating user no longer exists.
	#[serde(skip_serializing_if = "Option::is_none")]
	#[schema(nullable = false)]
	pub created_by: Option<CreatedBy>,
	#[schema(schema_with = object_schema)]
	pub object: &'static str,
	/// Event ID for the operation
	pub event: &'static str,
}

impl ApiKeyResponse {
	pub fn new(
		row: &ApiKeyRow,
		creator: Option<&Creator>,
		event: &'static str,
		scope: Vec<ScopeView>,
	) -> Self {
		Self {
			id: row.id.clone(),
			name: row.name.clone(),
			start: row.start.clone(),
			prefix: row.prefix.clone(),
			refill_interval: row.refill_interval,
			refill_amount: row.refill_amount,
			last_refill_at: row.last_refill_at.map(iso),
			enabled: row.enabled,
			rate_limit_enabled: row.rate_limit_enabled,
			rate_limit_time_window: row.rate_limit_time_window,
			rate_limit_max: row.rate_limit_max,
			request_count: row.request_count,
			remaining: row.remaining,
			last_request: row.last_request.map(iso),
			expires_at: row.expires_at.map(iso),
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
			permissions: row.permissions.clone(),
			scope,
			metadata: row.metadata.clone(),
			created_by: creator.map(|user| CreatedBy {
				id: user.id.clone(),
				name: user.name.clone(),
				image: user.image.clone(),
				email: user.email.clone(),
			}),
			object: OBJECT,
			event,
		}
	}

	pub fn from_joined(
		key: &ApiKeyWithCreator,
		event: &'static str,
		scope: Vec<ScopeView>,
	) -> Self {
		Self::new(&key.row, key.creator.as_ref(), event, scope)
	}
}

// Create and rotate responses: the only time the plaintext secret is shown.
// `Debug` redacts the secret.
#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyWithKeyResponse {
	/// Unique API key identifier
	pub id: String,
	/// Name for the API key
	#[schema(required = true)]
	pub name: Option<String>,
	/// Full API key (only shown once)
	pub key: String,
	/// Whether the API key is enabled
	pub enabled: bool,
	/// Creation timestamp
	pub created_at: String,
	/// Last update timestamp
	pub updated_at: String,
	/// Comma-separated permissions
	#[schema(required = true)]
	pub permissions: Option<String>,
	/// Access restrictions; empty means full access
	pub scope: Vec<ScopeView>,
	#[schema(schema_with = object_schema)]
	pub object: &'static str,
	/// Event ID for the operation
	pub event: &'static str,
}

impl ApiKeyWithKeyResponse {
	pub fn new(
		row: &ApiKeyRow,
		plaintext_key: String,
		event: &'static str,
		scope: Vec<ScopeView>,
	) -> Self {
		Self {
			id: row.id.clone(),
			name: row.name.clone(),
			key: plaintext_key,
			enabled: row.enabled,
			created_at: iso(row.created_at),
			updated_at: iso(row.updated_at),
			permissions: row.permissions.clone(),
			scope,
			object: OBJECT,
			event,
		}
	}
}

impl std::fmt::Debug for ApiKeyWithKeyResponse {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("ApiKeyWithKeyResponse")
			.field("id", &self.id)
			.field("name", &self.name)
			.field("key", &"<redacted>")
			.field("enabled", &self.enabled)
			.field("created_at", &self.created_at)
			.field("updated_at", &self.updated_at)
			.field("permissions", &self.permissions)
			.field("scope", &self.scope)
			.field("object", &self.object)
			.field("event", &self.event)
			.finish()
	}
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyListResponse {
	#[schema(schema_with = list_object_schema)]
	pub object: &'static str,
	/// List of API keys matching the query
	pub api_keys: Vec<ApiKeyResponse>,
	/// Total count of API keys
	pub total: i64,
	/// Current page index
	pub page: i64,
	/// Maximum number of keys returned
	pub limit: i64,
	/// Whether more results exist after this page.
	pub has_more: bool,
	/// Pass as `cursor` to fetch the next page. `null` on the last page.
	#[schema(required = true)]
	pub next_cursor: Option<String>,
	/// Event ID for the list operation
	pub event: &'static str,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeleteApiKeyResponse {
	/// Deleted API key identifier
	pub id: String,
	/// Success message
	pub message: &'static str,
	#[schema(schema_with = object_schema)]
	pub object: &'static str,
	/// Event ID for the operation
	pub event: &'static str,
}

// One requested restriction.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScopeInput {
	/// Domain the key may send from / open mailboxes on
	pub domain_id: String,
	/// One exact address on that domain; omit or null to allow every address on it
	#[schema(max_length = 255, nullable)]
	pub email: Option<String>,
}

// `POST /v1` body. Lengths are checked in `validate.rs`. (A `//` comment:
// doc comments become public OpenAPI descriptions.)
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[schema(example = json!({"name": "Organization wide key"}))]
pub struct CreateApiKeyBody {
	/// Name for the API key
	#[schema(min_length = 1, max_length = 255)]
	pub name: String,
	/// Restrict the key to these domains or addresses (sending and IMAP). Empty or omitted means full access.
	#[serde(default, deserialize_with = "present")]
	#[schema(max_items = 100, nullable = false)]
	pub scope: Option<Vec<ScopeInput>>,
}

// `PATCH /v1/{api_key_id}` body. Lengths are checked in `validate.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[schema(example = json!({"name": "Updated API Key Name"}))]
pub struct UpdateApiKeyBody {
	/// Name for the API key
	#[serde(default, deserialize_with = "present")]
	#[schema(min_length = 1, max_length = 255, nullable = false)]
	pub name: Option<String>,
	/// Replaces the key's restrictions; an empty list gives it full access.
	#[serde(default, deserialize_with = "present")]
	#[schema(max_items = 100, nullable = false)]
	pub scope: Option<Vec<ScopeInput>>,
}

/// For optional fields that may be omitted but not sent as `null`: serde
/// would otherwise read `null` as "omitted", and `{"name": null}` would turn
/// a type error into "Nothing to update".
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
	deserializer: D,
) -> Result<Option<T>, D::Error> {
	T::deserialize(deserializer).map(Some)
}

/// `GET /v1` query. Documentation only; parsed by `validate::list_query`.
#[derive(Debug, Clone, PartialEq, IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub struct ListApiKeysQueryDoc {
	/// Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination.
	#[param(max_length = 512)]
	pub cursor: Option<String>,
	/// Page number for pagination
	#[param(minimum = 1, default = 1)]
	pub page: Option<i64>,
	/// Number of keys to return per page
	#[param(minimum = 1, maximum = 100, default = 10)]
	pub limit: Option<i64>,
	/// Filter keys by their enabled status
	pub enabled: Option<bool>,
	/// Filter keys created by a specific user ID
	#[param(rename = "userId")]
	pub user_id: Option<String>,
	/// Search query to filter keys by name
	pub q: Option<String>,
	/// Comma-separated sort rules as field:order (e.g. createdAt:desc,name:asc). Fields: name, prefix, lastUsed, status, createdAt. Orders: asc, desc.
	#[param(
		pattern = r"^(name|prefix|lastUsed|status|createdAt):(asc|desc)(,(name|prefix|lastUsed|status|createdAt):(asc|desc))*$"
	)]
	pub sort: Option<String>,
}

/// `2025-12-10T12:34:56.789Z`, like JavaScript's `toISOString()`. Columns are
/// `timestamp` without time zone and hold UTC.
pub fn iso(at: NaiveDateTime) -> String {
	at.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
	use chrono::NaiveDate;

	use super::*;

	fn row() -> ApiKeyRow {
		let at = NaiveDate::from_ymd_opt(2026, 3, 29)
			.unwrap()
			.and_hms_micro_opt(10, 0, 0, 123_456)
			.unwrap();
		ApiKeyRow {
			id: "api_key_1".into(),
			name: Some("Production".into()),
			start: Some("rl_prod_abcdefghi".into()),
			prefix: Some("rl_prod".into()),
			key: "hash".into(),
			refill_interval: None,
			refill_amount: None,
			last_refill_at: None,
			enabled: true,
			rate_limit_enabled: true,
			rate_limit_time_window: 1000,
			rate_limit_max: 100,
			request_count: 0,
			remaining: Some(100),
			last_request: Some(at),
			expires_at: None,
			created_at: at,
			updated_at: at,
			permissions: None,
			metadata: None,
			deleted_at: None,
		}
	}

	#[test]
	fn response_field_names_order_and_nulls() {
		let creator = Creator {
			id: "u1".into(),
			name: Some("Test".into()),
			image: None,
			email: "t@example.com".into(),
		};
		let scope = vec![ScopeView {
			domain_id: "d1".into(),
			domain: "example.com".into(),
			email: None,
		}];
		let json = serde_json::to_string(&ApiKeyResponse::new(
			&row(),
			Some(&creator),
			event::GET,
			scope,
		))
		.unwrap();
		assert_eq!(
			json,
			r#"{"id":"api_key_1","name":"Production","start":"rl_prod_abcdefghi","prefix":"rl_prod","refillInterval":null,"refillAmount":null,"lastRefillAt":null,"enabled":true,"rateLimitEnabled":true,"rateLimitTimeWindow":1000,"rateLimitMax":100,"requestCount":0,"remaining":100,"lastRequest":"2026-03-29T10:00:00.123Z","expiresAt":null,"createdAt":"2026-03-29T10:00:00.123Z","updatedAt":"2026-03-29T10:00:00.123Z","permissions":null,"scope":[{"domainId":"d1","domain":"example.com","email":null}],"metadata":null,"createdBy":{"id":"u1","name":"Test","image":null,"email":"t@example.com"},"object":"api_key","event":"api-key.get"}"#
		);
	}

	#[test]
	fn created_by_is_omitted_without_a_creator() {
		let value =
			serde_json::to_value(ApiKeyResponse::new(&row(), None, event::UPDATE, vec![])).unwrap();
		assert!(value.get("createdBy").is_none());
		assert_eq!(value["scope"], serde_json::json!([]));
	}

	#[test]
	fn with_key_response_fields_and_a_redacted_debug() {
		let response =
			ApiKeyWithKeyResponse::new(&row(), "rl_prod_secret".into(), event::CREATE, vec![]);
		assert!(!format!("{response:?}").contains("rl_prod_secret"));
		let json = serde_json::to_string(&response).unwrap();
		assert_eq!(
			json,
			r#"{"id":"api_key_1","name":"Production","key":"rl_prod_secret","enabled":true,"createdAt":"2026-03-29T10:00:00.123Z","updatedAt":"2026-03-29T10:00:00.123Z","permissions":null,"scope":[],"object":"api_key","event":"api-key.create"}"#
		);
	}
}
