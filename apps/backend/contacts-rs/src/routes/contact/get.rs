//! `GET /retrieve/{contact_id}`: one contact, by id or by email.

use axum::{
	extract::{Path, State},
	response::Response,
};
use reloop_service::{ApiResult, audit::RequestInfo, auth::Auth};
use serde_json::{Map, Value};

use super::{
	errors,
	models::{CONTACT_COLUMNS, ChannelRef, ContactResponse, ContactRow, GroupRef, subscription_of},
	shared::Call,
};
use crate::state::AppState;

/// Retrieve Contact
///
/// Retrieves a contact by ID
#[utoipa::path(
	get,
	path = "/v1/retrieve/{contact_id}",
	tag = "Contact",
	operation_id = "getApiContactsV1RetrieveByContact_id",
	params(("contact_id" = String, Path, description = "Unique contact identifier")),
	responses(
		(status = 200, body = ContactResponse),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody, description = "API key restricted to specific domains or addresses (`api_key_scope`): contacts are the whole organization's audience"),
		(status = 404, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn get_contact(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(contact_id): Path<String>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		call.require_full_access().await?;
		get(&state, call.org(), &contact_id).await
	}
	.await;
	call.respond(result)
}

/// `decodeURIComponent`, or the input when it is not valid percent-encoding.
fn decode_once(value: &str) -> String {
	percent_decode(value).unwrap_or_else(|| value.to_string())
}

fn percent_decode(value: &str) -> Option<String> {
	let bytes = value.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%' {
			let hex = value.get(i + 1..i + 3)?;
			out.push(u8::from_str_radix(hex, 16).ok()?);
			i += 3;
		} else {
			out.push(bytes[i]);
			i += 1;
		}
	}
	String::from_utf8(out).ok()
}

pub async fn get(
	state: &AppState,
	organization_id: &str,
	contact_id: &str,
) -> ApiResult<ContactResponse> {
	// The id may be an email; the TS route decoded it once more.
	let decoded = decode_once(contact_id);
	let contact: Option<ContactRow> = sqlx::query_as(&format!(
		"SELECT {CONTACT_COLUMNS} FROM contact
		 WHERE (id = $1 OR id = $2 OR email = $3 OR email = $4)
		   AND organization_id = $5 AND deleted_at IS NULL
		 LIMIT 1"
	))
	.bind(&decoded)
	.bind(contact_id)
	.bind(decoded.to_lowercase())
	.bind(contact_id.to_lowercase())
	.bind(organization_id)
	.fetch_optional(&state.db)
	.await
	.map_err(errors::database)?;
	let Some(contact) = contact else {
		return Err(errors::contact_not_found());
	};

	// Three keyed reads, run together (the TS relational query).
	let properties = sqlx::query_as::<_, (String, String)>(
		"SELECT cp.property_name, cpv.value
		 FROM contact_property_value cpv JOIN contact_property cp ON cpv.property_id = cp.id
		 WHERE cpv.contact_id = $1 AND cpv.deleted_at IS NULL",
	)
	.bind(&contact.id)
	.fetch_all(&state.db);
	// Membership rows of soft-deleted groups are still listed, as in TS.
	let groups = sqlx::query_as::<_, (String, String)>(
		r#"SELECT g.id, g.name
		 FROM contact_group cg JOIN "group" g ON cg.group_id = g.id
		 WHERE cg.contact_id = $1 AND cg.deleted_at IS NULL"#,
	)
	.bind(&contact.id)
	.fetch_all(&state.db);
	let channels = sqlx::query_as::<_, (String, String, String)>(
		"SELECT c.id, c.name, cs.status::text
		 FROM channel_subscription cs JOIN channel c ON cs.channel_id = c.id
		 WHERE cs.contact_id = $1 AND cs.deleted_at IS NULL AND c.deleted_at IS NULL",
	)
	.bind(&contact.id)
	.fetch_all(&state.db);
	let (properties, groups, channels) =
		tokio::try_join!(properties, groups, channels).map_err(errors::database)?;

	let properties: Map<String, Value> = properties
		.into_iter()
		.map(|(name, value)| (name, Value::String(value)))
		.collect();
	let groups = groups
		.into_iter()
		.map(|(id, name)| GroupRef { id, name })
		.collect();
	let channels = channels
		.into_iter()
		.map(|(id, name, status)| ChannelRef {
			id,
			name,
			subscription: subscription_of(&status),
		})
		.collect();
	Ok(ContactResponse::from_row(
		&contact, properties, groups, channels,
	))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_like_decode_uri_component() {
		assert_eq!(decode_once("a%40b.co"), "a@b.co");
		assert_eq!(decode_once("100%"), "100%");
		assert_eq!(decode_once("%E0%A4%A"), "%E0%A4%A");
		assert_eq!(decode_once("con_1"), "con_1");
	}
}
