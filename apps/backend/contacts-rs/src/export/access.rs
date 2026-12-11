//! Who may download an emailed export (`export-download.access.ts`).
//!
//! An export belongs to an organization: only its members may download it,
//! so a forwarded or leaked link is useless on its own.
//!
//! - No credentials: sign in first.
//! - Session: allowed while the user is a member of the export's
//!   organization. Membership is read from the database; the session's
//!   active organization is not trusted on its own.
//! - API key / OAuth / internal: allowed when bound to that organization,
//!   except an API key restricted to some domains or addresses.

use reloop_service::auth::{AuthContext, AuthType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
	Allow,
	Login,
	Forbidden,
}

/// `decideExportDownloadAccess`. `is_member` and `is_restricted` are only
/// called when needed; an error from either refuses (fail closed).
pub async fn decide<M, R>(
	ctx: Option<&AuthContext>,
	organization_id: &str,
	is_member: M,
	is_restricted: R,
) -> anyhow::Result<Access>
where
	M: AsyncFnOnce(&str) -> anyhow::Result<bool>,
	R: AsyncFnOnce(&AuthContext) -> anyhow::Result<bool>,
{
	let Some(ctx) = ctx else {
		return Ok(Access::Login);
	};
	if ctx.auth_type == AuthType::Session {
		return Ok(if is_member(&ctx.user_id).await? {
			Access::Allow
		} else {
			Access::Forbidden
		});
	}
	if ctx.organization_id.as_deref() != Some(organization_id) {
		return Ok(Access::Forbidden);
	}
	if is_restricted(ctx).await? {
		return Ok(Access::Forbidden);
	}
	Ok(Access::Allow)
}

/// Browsers are sent to sign in; API clients get a JSON 401.
pub fn wants_html(accept: Option<&str>) -> bool {
	accept.is_some_and(|a| a.contains("text/html"))
}

/// `encodeURIComponent`: UTF-8 bytes percent-encoded except
/// `A-Z a-z 0-9 - _ . ! ~ * ' ( )`.
fn encode_uri_component(value: &str) -> String {
	let mut out = String::with_capacity(value.len() * 3);
	for byte in value.bytes() {
		if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
			out.push(byte as char);
		} else {
			out.push_str(&format!("%{byte:02X}"));
		}
	}
	out
}

/// Dashboard login that comes back to `return_to` (a same-origin path).
pub fn login_redirect_location(return_to: &str) -> String {
	format!(
		"/dashboard/login?redirectTo={}",
		encode_uri_component(return_to)
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn ctx(auth_type: AuthType, org: Option<&str>, key: Option<&str>) -> AuthContext {
		AuthContext {
			user_id: "u1".into(),
			organization_id: org.map(Into::into),
			platform_role: None,
			auth_type,
			api_key_id: key.map(Into::into),
		}
	}

	async fn run(c: Option<&AuthContext>, member: bool, restricted: bool) -> Access {
		decide(
			c,
			"org_1",
			async |_: &str| Ok(member),
			async |_: &AuthContext| Ok(restricted),
		)
		.await
		.unwrap()
	}

	#[tokio::test]
	async fn decisions_match_the_typescript() {
		assert_eq!(run(None, true, false).await, Access::Login);
		// Sessions: membership decides, whatever the active organization.
		let session_other_org = ctx(AuthType::Session, Some("org_2"), None);
		assert_eq!(
			run(Some(&session_other_org), true, false).await,
			Access::Allow
		);
		assert_eq!(
			run(Some(&session_other_org), false, false).await,
			Access::Forbidden
		);
		let session_no_org = ctx(AuthType::Session, None, None);
		assert_eq!(run(Some(&session_no_org), true, false).await, Access::Allow);
		// Keys: bound to the export's organization and unrestricted.
		let key = ctx(AuthType::Apikey, Some("org_1"), Some("k"));
		assert_eq!(run(Some(&key), false, false).await, Access::Allow);
		assert_eq!(run(Some(&key), false, true).await, Access::Forbidden);
		let other_key = ctx(AuthType::Apikey, Some("org_2"), Some("k"));
		assert_eq!(run(Some(&other_key), true, false).await, Access::Forbidden);
		let oauth = ctx(AuthType::Oauth, Some("org_1"), None);
		assert_eq!(run(Some(&oauth), false, false).await, Access::Allow);
	}

	#[tokio::test]
	async fn lookup_errors_refuse() {
		let session = ctx(AuthType::Session, None, None);
		let result = decide(
			Some(&session),
			"org_1",
			async |_: &str| anyhow::bail!("db down"),
			async |_: &AuthContext| Ok(false),
		)
		.await;
		assert!(result.is_err());
	}

	#[test]
	fn redirect_matches_encode_uri_component() {
		assert_eq!(
			login_redirect_location("/api/contacts/export/download?token=a.b-c_d"),
			"/dashboard/login?redirectTo=%2Fapi%2Fcontacts%2Fexport%2Fdownload%3Ftoken%3Da.b-c_d"
		);
		assert_eq!(encode_uri_component("a b/ü~*"), "a%20b%2F%C3%BC~*");
		assert!(wants_html(Some("text/html,application/xhtml+xml")));
		assert!(!wants_html(Some("application/json")));
		assert!(!wants_html(None));
	}
}
