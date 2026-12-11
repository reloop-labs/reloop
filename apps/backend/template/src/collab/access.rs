//! Who may join a room: the queries behind the upgrade check and the
//! periodic re-check.

use reloop_service::{
	auth::{AuthContext, AuthType},
	membership,
};
use sqlx::PgPool;

use super::presence::Profile;

/// Template ids are `tmpl_<cuid2>`; anything else cannot be a room, and is
/// refused before it reaches the database or a Redis key.
pub fn is_room_name(name: &str) -> bool {
	(1..=128).contains(&name.len())
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// TS `templateModel.findByIdAndOrg` (not deleted, this organization).
pub async fn template_in_organization(
	db: &PgPool,
	template_id: &str,
	organization_id: &str,
) -> sqlx::Result<bool> {
	sqlx::query_scalar(
		"SELECT EXISTS (SELECT 1 FROM template WHERE id = $1 AND organization_id = $2 AND deleted_at IS NULL)",
	)
	.bind(template_id)
	.bind(organization_id)
	.fetch_one(db)
	.await
}

/// Whether the caller belongs to the organization it acts for. A session's
/// active organization can outlive its membership, so it is checked here;
/// an API key belongs to its organization by construction.
pub async fn is_member(
	db: &PgPool,
	ctx: &AuthContext,
	organization_id: &str,
) -> sqlx::Result<bool> {
	match ctx.auth_type {
		AuthType::Apikey | AuthType::Internal => {
			Ok(ctx.organization_id.as_deref() == Some(organization_id))
		}
		AuthType::Session | AuthType::Oauth => {
			membership::is_member(db, &ctx.user_id, organization_id).await
		}
	}
}

/// The profile `resolveSessionWithProfile` returned (better-auth reads the
/// same `user` row). Sessions only, as in TS.
pub async fn profile(db: &PgPool, ctx: &AuthContext) -> sqlx::Result<Option<Profile>> {
	if ctx.auth_type != AuthType::Session {
		return Ok(None);
	}
	let row: Option<(String, String, Option<String>)> =
		sqlx::query_as(r#"SELECT name, email, image FROM "user" WHERE id = $1"#)
			.bind(&ctx.user_id)
			.fetch_optional(db)
			.await?;
	Ok(row.map(|(name, email, image)| Profile { name, email, image }))
}

/// The `MESSAGE_USER_INFO` body, key for key what TS sent with
/// `JSON.stringify` (absent profile fields are left out, a missing image
/// is `null`).
pub fn user_info_json(
	ctx: &AuthContext,
	organization_id: &str,
	profile: Option<&Profile>,
) -> String {
	let mut body = serde_json::Map::new();
	body.insert("id".into(), ctx.user_id.clone().into());
	body.insert("activeOrganizationId".into(), organization_id.into());
	if let Some(profile) = profile {
		body.insert("email".into(), profile.email.clone().into());
		body.insert("name".into(), profile.name.clone().into());
		body.insert("image".into(), profile.image.clone().into());
	}
	serde_json::Value::Object(body).to_string()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn room_names_are_template_ids() {
		assert!(is_room_name("tmpl_x8k2m9q0w1e2r3t4y5u6i7o8"));
		for bad in ["", "../x", "a b", "tmpl_*", "yjsdoc:x", &"a".repeat(129)] {
			assert!(!is_room_name(bad), "{bad}");
		}
	}

	#[test]
	fn user_info_matches_the_ts_json() {
		let ctx = AuthContext {
			user_id: "u1".into(),
			organization_id: Some("o1".into()),
			platform_role: None,
			auth_type: AuthType::Session,
			api_key_id: None,
		};
		let profile = Profile {
			name: "Ann".into(),
			email: "ann@example.com".into(),
			image: None,
		};
		assert_eq!(
			user_info_json(&ctx, "o1", Some(&profile)),
			r#"{"id":"u1","activeOrganizationId":"o1","email":"ann@example.com","name":"Ann","image":null}"#
		);
		assert_eq!(
			user_info_json(&ctx, "o1", None),
			r#"{"id":"u1","activeOrganizationId":"o1"}"#
		);
	}
}
