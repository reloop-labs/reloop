//! Step 2 (`verifyDomainAuth_step2`): the organization's live (not deleted)
//! domain named by `from`, or 404 `domainNotFound`.
//!
//! The platform domain (e.g. reloop.sh) is owned by the system/platform org
//! and sent via reloop-email + `RELOOP_API_KEY`. Customer orgs cannot
//! register it (create-domain reserved), so the normal ownership check is
//! sufficient.

use sqlx::PgPool;

use super::db;
use crate::{
	errors::{self, SendResult},
	models::SendingDomain,
};

/// `verifyDomainAuth_step2`.
pub async fn verify_domain_auth_step2(
	db: &PgPool,
	organization_id: &str,
	domain_name: &str,
) -> SendResult<SendingDomain> {
	match db::find_sending_domain(db, organization_id, domain_name).await? {
		Some(domain) => Ok(domain),
		None => Err(errors::domain_not_found(domain_name).into()),
	}
}
