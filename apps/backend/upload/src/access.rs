//! Who may read or delete a file.
//!
//! Files uploaded with an active organization belong to it: any caller acting
//! for that organization (session with it active, its API keys, OAuth tokens
//! bound to it, internal calls naming it) may read and delete them, and no
//! one else. Files with no organization (uploaded during onboarding, or
//! before 2.0.1) keep the original rules: the uploader, plus internal
//! services for reads.

use reloop_service::auth::{AuthContext, AuthType};

/// The ownership columns of an `upload` row.
pub struct FileOwner<'a> {
	pub user_id: &'a str,
	pub organization_id: Option<&'a str>,
}

pub fn can_read(file: &FileOwner, ctx: &AuthContext) -> bool {
	match file.organization_id {
		Some(org) => ctx.organization_id.as_deref() == Some(org),
		None => ctx.auth_type == AuthType::Internal || ctx.user_id == file.user_id,
	}
}

pub fn can_delete(file: &FileOwner, ctx: &AuthContext) -> bool {
	match file.organization_id {
		Some(org) => ctx.organization_id.as_deref() == Some(org),
		None => ctx.user_id == file.user_id,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ctx(user: &str, org: Option<&str>, auth_type: AuthType) -> AuthContext {
		AuthContext {
			user_id: user.into(),
			organization_id: org.map(Into::into),
			platform_role: None,
			auth_type,
			api_key_id: None,
		}
	}

	const ORG_FILE: FileOwner = FileOwner {
		user_id: "alice",
		organization_id: Some("org_a"),
	};
	const LEGACY_FILE: FileOwner = FileOwner {
		user_id: "alice",
		organization_id: None,
	};

	#[test]
	fn org_files_belong_to_the_organization() {
		// A teammate in the same org (session or API key) has access.
		for t in [
			AuthType::Session,
			AuthType::Apikey,
			AuthType::Oauth,
			AuthType::Internal,
		] {
			assert!(can_read(&ORG_FILE, &ctx("bob", Some("org_a"), t)));
			assert!(can_delete(&ORG_FILE, &ctx("bob", Some("org_a"), t)));
		}
		// The uploader acting for another org, or with none, does not.
		assert!(!can_read(
			&ORG_FILE,
			&ctx("alice", Some("org_b"), AuthType::Session)
		));
		assert!(!can_read(&ORG_FILE, &ctx("alice", None, AuthType::Session)));
		assert!(!can_delete(
			&ORG_FILE,
			&ctx("alice", Some("org_b"), AuthType::Apikey)
		));
		// Internal calls are scoped to the org they name.
		assert!(!can_read(
			&ORG_FILE,
			&ctx("svc", Some("org_b"), AuthType::Internal)
		));
	}

	#[test]
	fn files_without_an_org_keep_the_per_user_rules() {
		assert!(can_read(
			&LEGACY_FILE,
			&ctx("alice", Some("org_b"), AuthType::Session)
		));
		assert!(!can_read(
			&LEGACY_FILE,
			&ctx("bob", Some("org_a"), AuthType::Session)
		));
		assert!(can_read(
			&LEGACY_FILE,
			&ctx("svc", Some("org_x"), AuthType::Internal)
		));
		assert!(can_delete(
			&LEGACY_FILE,
			&ctx("alice", None, AuthType::Session)
		));
		assert!(!can_delete(
			&LEGACY_FILE,
			&ctx("svc", Some("org_a"), AuthType::Internal)
		));
	}
}
