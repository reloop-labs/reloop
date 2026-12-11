//! `GET /v1/groups/{group_id}/contacts`: a group's members in membership
//! order (oldest first). `search` (email) and `status` narrow the page and
//! `total`; the subscribed/unsubscribed counts cover the whole group.

use std::collections::HashMap;

use axum::{
	extract::{Path, Query, State},
	response::Response,
};
use chrono::NaiveDateTime;
use reloop_service::{
	ApiResult,
	audit::RequestInfo,
	auth::Auth,
	pagination::{decode_cursor, encode_cursor},
};
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};
use utoipa::ToSchema;

use super::CONTACTS_LIMIT;
use crate::{
	routes::contact::{
		errors,
		shared::{Call, QueryParams, contains_pattern, iso, webhook_events},
		validate::{ContactQuery, contact_query},
	},
	state::AppState,
};

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupContact {
	pub id: String,
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: String,
	#[schema(value_type = Object)]
	pub properties: Map<String, Value>,
	pub created_at: String,
	pub updated_at: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupWithContacts {
	pub id: String,
	pub name: String,
	pub created_at: String,
	pub updated_at: String,
	pub contacts: Vec<GroupContact>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupContactListResponse {
	pub object: &'static str,
	pub group: GroupWithContacts,
	pub total: i64,
	pub subscribed_contacts: i64,
	pub unsubscribed_contacts: i64,
	pub page: i64,
	pub limit: i64,
	pub has_more: bool,
	pub next_cursor: Option<String>,
	pub event: &'static str,
}

/// List Contacts in Group
///
/// List all contacts belonging to a specific group
#[utoipa::path(
	get,
	path = "/v1/groups/{group_id}/contacts",
	tag = "Groups",
	operation_id = "getApiContactsV1GroupsByGroup_idContacts",
	params(
		("group_id" = String, Path, description = "ID of the group"),
		("cursor" = Option<String>, Query, description = "Opaque cursor from a previous response's `nextCursor`. Returns the page after it; `page` is ignored when set. See https://reloop.sh/docs/api/pagination."),
		("page" = Option<i64>, Query, description = "Page number (1-based)"),
		("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 100)"),
		("search" = Option<String>, Query, description = "Search by email"),
		("status" = Option<String>, Query, description = "Filter by status. Pass one status, or several comma-separated (e.g. subscribed,blocked) to match any of them."),
	),
	responses(
		(status = 200, body = GroupContactListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 429, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_group_contacts(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(group_id): Path<String>,
	Query(params): Query<Vec<(String, String)>>,
) -> Response {
	let mut call = Call::new(&state, &ctx, request);
	let result = async {
		let query = contact_query(&QueryParams::new(params))?;
		call.require_full_access().await?;
		call.limit(&CONTACTS_LIMIT).await?;
		list(&state.db, call.org(), &group_id, &query).await
	}
	.await;
	call.respond(result)
}

/// The member filter (`search`, `status`) on `contact`, or `None`.
fn push_match(qb: &mut QueryBuilder<'_, Postgres>, query: &ContactQuery) {
	let mut first = true;
	if !query.statuses.is_empty() {
		let statuses: Vec<String> = query.statuses.iter().map(|s| s.to_string()).collect();
		qb.push("c.status::text = ANY(")
			.push_bind(statuses)
			.push(")");
		first = false;
	}
	if let Some(search) = &query.search {
		if !first {
			qb.push(" AND ");
		}
		qb.push("c.email ILIKE ")
			.push_bind(contains_pattern(search))
			.push(" ESCAPE '\\'");
	}
}

fn has_match(query: &ContactQuery) -> bool {
	!query.statuses.is_empty() || query.search.is_some()
}

#[derive(sqlx::FromRow)]
struct MemberRow {
	membership_created_at: NaiveDateTime,
	membership_id: String,
	id: String,
	email: String,
	first_name: Option<String>,
	last_name: Option<String>,
	status: String,
	created_at: NaiveDateTime,
	updated_at: NaiveDateTime,
	deleted: bool,
}

pub async fn list(
	db: &PgPool,
	organization_id: &str,
	group_id: &str,
	query: &ContactQuery,
) -> ApiResult<GroupContactListResponse> {
	let position = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = if position.is_some() {
		0
	} else {
		(query.page - 1) * query.limit
	};

	let group = sqlx::query_as::<_, (String, String, NaiveDateTime, NaiveDateTime)>(
		r#"SELECT id, name, created_at, updated_at FROM "group"
		 WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL"#,
	)
	.bind(group_id)
	.bind(organization_id)
	.fetch_optional(db);

	// Per-status member counts; `matching` honours search/status.
	let mut counts = QueryBuilder::<Postgres>::new("SELECT c.status::text, count(*), ");
	if has_match(query) {
		counts.push("count(*) FILTER (WHERE ");
		push_match(&mut counts, query);
		counts.push(")");
	} else {
		counts.push("count(*)");
	}
	counts
		.push(
			" FROM contact_group cg JOIN contact c ON cg.contact_id = c.id
			 WHERE cg.group_id = ",
		)
		.push_bind(group_id.to_string())
		.push(" AND cg.organization_id = ")
		.push_bind(organization_id.to_string())
		.push(" AND cg.deleted_at IS NULL AND c.deleted_at IS NULL GROUP BY c.status");

	// The page, over memberships; with a filter, only matching live contacts.
	let mut rows = QueryBuilder::<Postgres>::new(
		"SELECT cg.created_at AS membership_created_at, cg.id AS membership_id,
		   c.id, c.email, c.first_name, c.last_name, c.status::text AS status,
		   c.created_at, c.updated_at, c.deleted_at IS NOT NULL AS deleted
		 FROM contact_group cg JOIN contact c ON cg.contact_id = c.id
		 WHERE cg.group_id = ",
	);
	rows.push_bind(group_id.to_string())
		.push(" AND cg.organization_id = ")
		.push_bind(organization_id.to_string())
		.push(" AND cg.deleted_at IS NULL");
	if has_match(query) {
		rows.push(" AND c.organization_id = ")
			.push_bind(organization_id.to_string())
			.push(" AND c.deleted_at IS NULL AND ");
		push_match(&mut rows, query);
	}
	if let Some(position) = &position {
		rows.push(" AND (date_trunc('milliseconds', cg.created_at), cg.id) > (")
			.push_bind(position.created_at)
			.push("::timestamp, ")
			.push_bind(position.id.clone())
			.push(")");
	}
	rows.push(" ORDER BY date_trunc('milliseconds', cg.created_at) ASC, cg.id ASC LIMIT ")
		.push_bind(query.limit + 1)
		.push(" OFFSET ")
		.push_bind(offset);

	let counts_query = counts.build_query_as::<(String, i64, i64)>();
	let rows_query = rows.build_query_as::<MemberRow>();
	let (group, counts, mut members) =
		tokio::try_join!(group, counts_query.fetch_all(db), rows_query.fetch_all(db))
			.map_err(errors::database)?;
	let Some((id, name, created_at, updated_at)) = group else {
		return Err(errors::group_not_found(group_id));
	};

	let (mut total, mut subscribed, mut unsubscribed) = (0, 0, 0);
	for (status, count, matching) in counts {
		total += matching;
		match status.as_str() {
			"subscribed" => subscribed = count,
			"unsubscribed" => unsubscribed = count,
			_ => {}
		}
	}

	let has_more = members.len() as i64 > query.limit;
	members.truncate(query.limit as usize);
	let next_cursor = match members.last() {
		Some(last) if has_more => Some(encode_cursor(
			last.membership_created_at,
			&last.membership_id,
		)),
		_ => None,
	};
	// Soft-deleted contacts are dropped after paging, as in TS.
	members.retain(|m| !m.deleted);

	let ids: Vec<&str> = members.iter().map(|m| m.id.as_str()).collect();
	let mut properties: HashMap<String, Map<String, Value>> = HashMap::new();
	if !ids.is_empty() {
		let rows: Vec<(String, String, String)> = sqlx::query_as(
			"SELECT cpv.contact_id, cp.property_name, cpv.value
			 FROM contact_property_value cpv JOIN contact_property cp ON cpv.property_id = cp.id
			 WHERE cpv.contact_id = ANY($1) AND cpv.deleted_at IS NULL",
		)
		.bind(&ids)
		.fetch_all(db)
		.await
		.map_err(errors::database)?;
		for (contact_id, name, value) in rows {
			properties
				.entry(contact_id)
				.or_default()
				.insert(name, Value::String(value));
		}
	}

	let contacts = members
		.into_iter()
		.map(|m| GroupContact {
			properties: properties.remove(&m.id).unwrap_or_default(),
			id: m.id,
			email: m.email,
			first_name: m.first_name,
			last_name: m.last_name,
			status: m.status,
			created_at: iso(&m.created_at),
			updated_at: iso(&m.updated_at),
		})
		.collect();

	Ok(GroupContactListResponse {
		object: "contact_group",
		group: GroupWithContacts {
			id,
			name,
			created_at: iso(&created_at),
			updated_at: iso(&updated_at),
			contacts,
		},
		total,
		subscribed_contacts: subscribed,
		unsubscribed_contacts: unsubscribed,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
		event: webhook_events::GROUP_LIST,
	})
}
