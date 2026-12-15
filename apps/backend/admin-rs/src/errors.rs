//! Errors shared by several route groups. Errors only one group returns live
//! in that group's folder (`routes/<group>/errors.rs`).
//!
//! Every error is `ApiError::new(status, message).why(..).fix(..)` with the
//! TS wording. Unexpected failures (SQL, Redis, NATS) go through
//! `ApiError::internal(e)`, which logs the cause and answers a generic 500.

use reloop_service::ApiError;

/// Organizations, spam, sending-ips and credits all answer this.
pub fn organization_not_found(organization_id: &str) -> ApiError {
	ApiError::new(404, "Organization not found")
		.why(format!("No organization with id {organization_id}"))
		.fix("Check the organization id and try again")
}

/// Users and suspects answer this.
pub fn user_not_found(user_id: &str) -> ApiError {
	ApiError::new(404, "User not found")
		.why(format!("No user with id {user_id}"))
		.fix("Check the user id and try again")
}
