use chrono::{NaiveDateTime, Utc};
use sqlx::PgPool;

/// True while a ban is active. A ban without an expiry is permanent.
pub fn is_banned(banned: Option<bool>, ban_expires: Option<NaiveDateTime>) -> bool {
	if banned != Some(true) {
		return false;
	}
	match ban_expires {
		None => true,
		Some(expires) => expires.and_utc() > Utc::now(),
	}
}

/// Ban check used on every auth path. Lookup failures count as not banned,
/// matching the TypeScript middleware.
pub async fn is_user_banned(db: &PgPool, user_id: &str) -> bool {
	let row: Result<Option<(Option<bool>, Option<NaiveDateTime>)>, _> =
		sqlx::query_as(r#"SELECT banned, ban_expires FROM "user" WHERE id = $1"#)
			.bind(user_id)
			.fetch_optional(db)
			.await;
	match row {
		Ok(Some((banned, expires))) => is_banned(banned, expires),
		_ => false,
	}
}

#[cfg(test)]
mod tests {
	use chrono::Duration;

	use super::*;

	#[test]
	fn ban_rules() {
		let now = Utc::now().naive_utc();
		assert!(!is_banned(None, None));
		assert!(!is_banned(Some(false), None));
		assert!(is_banned(Some(true), None));
		assert!(is_banned(Some(true), Some(now + Duration::hours(1))));
		assert!(!is_banned(Some(true), Some(now - Duration::hours(1))));
	}
}
