//! `POST /v1/check-recipient` (TS: `routes/kumomta/check-recipient/*`).
//! Hidden. No auth macro; the guard (`check-recipient.guard.ts`) decides.

use axum::{Json, extract::State, http::HeaderMap};
use reloop_service::{ApiError, ApiResult, audit::RequestInfo, scope::js_trim};

use super::{
	check_recipient_guard::{
		CheckRecipientGuardOptions, MissCounterStore, admit_check_recipient,
		record_check_recipient_result,
	},
	db,
	models::{CheckRecipientBody, CheckRecipientResponse},
};
use crate::{
	extract::{JsonBody, field_error, js_len},
	internal_secret::INTERNAL_SECRET_HEADER,
	state::AppState,
};

/// `email: t.String({ maxLength: 320 })`.
const EMAIL_MAX_LENGTH: usize = 320;

/// `windowSeconds` of the default guard.
pub const WINDOW_SECONDS: u64 = 60;

/// Check Inbound Recipient Mailbox
///
/// Internal endpoint for the inbound KumoMTA: whether the recipient has an active mailbox or IMAP account. Callers without the internal secret are rate limited on unknown addresses.
pub async fn check_recipient(
	State(state): State<AppState>,
	headers: HeaderMap,
	request: RequestInfo,
	JsonBody(body): JsonBody<CheckRecipientBody>,
) -> ApiResult<Json<CheckRecipientResponse>> {
	let guard = CheckRecipientGuardOptions {
		store: state.cache.clone(),
		require_secret: state.config.check_recipient_require_secret,
		max_misses: state.config.check_recipient_max_misses,
		window_seconds: WINDOW_SECONDS,
		internal_secret: state.config.configured_internal_secret.clone(),
	};
	let db = state.db.clone();
	run(
		&guard,
		&headers,
		request.ip_address.as_deref(),
		body,
		|email| {
			let db = db.clone();
			async move {
				db::active_mailbox_id(&db, &email)
					.await
					.map(|id| id.is_some())
			}
		},
	)
	.await
	.map(Json)
}

/// The route body (`createCheckRecipientRoute`): validate, admit, look up,
/// charge the miss. `lookup` is "is there an active mailbox at this exact
/// address".
pub async fn run<S, L, F>(
	guard: &CheckRecipientGuardOptions<S>,
	headers: &HeaderMap,
	ip: Option<&str>,
	body: CheckRecipientBody,
	lookup: L,
) -> ApiResult<CheckRecipientResponse>
where
	S: MissCounterStore,
	L: Fn(String) -> F,
	F: Future<Output = sqlx::Result<bool>>,
{
	if js_len(&body.email) > EMAIL_MAX_LENGTH {
		return Err(ApiError::validation(
			"body",
			vec![field_error(
				"/email",
				format!("Expected string length less or equal to {EMAIL_MAX_LENGTH}"),
			)],
		));
	}
	// Mailbox enumeration guard; see check_recipient_guard.rs. A header that
	// is not valid UTF-8 is still a (wrong) secret.
	let secret = headers
		.get(INTERNAL_SECRET_HEADER)
		.map(|value| value.to_str().unwrap_or(""));
	let caller = admit_check_recipient(guard, secret, ip).await?;
	let result = check_recipient_controller(&body.email, lookup).await?;
	record_check_recipient_result(guard, &caller, result.allowed).await;
	Ok(result)
}

/// `***@example.com`: logs keep the domain for debugging, not the mailbox.
pub fn mask_address(email: &str) -> String {
	match email.rfind('@') {
		None => "***".to_string(),
		Some(at) => format!("***{}", &email[at..]),
	}
}

/// The plus-addressing fallback: `user+alias@domain.com` → `user@domain.com`
/// (`split("@")`, first two parts; `split("+")[0]`), when both parts are
/// non-empty.
pub fn base_address(normalized: &str) -> Option<String> {
	if !normalized.contains('+') {
		return None;
	}
	let mut parts = normalized.split('@');
	let local_part = parts.next().filter(|p| !p.is_empty())?;
	let domain_part = parts.next().filter(|p| !p.is_empty())?;
	let base_local_part = local_part.split('+').next().unwrap_or_default();
	Some(format!("{base_local_part}@{domain_part}"))
}

/// `checkRecipientController`.
pub async fn check_recipient_controller<L, F>(
	email: &str,
	lookup: L,
) -> ApiResult<CheckRecipientResponse>
where
	L: Fn(String) -> F,
	F: Future<Output = sqlx::Result<bool>>,
{
	let result = async {
		let normalized = js_trim(&email.to_lowercase()).to_string();
		let mut found = lookup(normalized.clone()).await?;
		// Fallback: If recipient is plus-addressed (e.g. user+alias@domain.com), try base email
		if !found && let Some(base) = base_address(&normalized) {
			found = lookup(base).await?;
		}
		Ok::<_, sqlx::Error>(found)
	}
	.await;
	match result {
		Ok(allowed) => {
			tracing::info!(
				"[CHECK-RECIPIENT] {} -> allowed={allowed}",
				mask_address(email)
			);
			Ok(CheckRecipientResponse { allowed })
		}
		Err(error) => {
			tracing::error!(
				"[CHECK-RECIPIENT] Error checking recipient {}: {error}",
				mask_address(email)
			);
			// The TS put the driver's message in `why`; this endpoint is
			// unauthenticated, so it stays in the log.
			Err(
				ApiError::new(500, "Internal server error during recipient check")
					.why("The mailbox lookup failed.")
					.fix("Check domain service logs"),
			)
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	};

	use axum::http::HeaderValue;

	use super::{super::check_recipient_guard::tests::MemoryCounter, *};

	// --- check-recipient.test.ts -----------------------------------------

	#[tokio::test]
	async fn exact_active_mailbox_match_is_allowed() {
		let result = check_recipient_controller("hello@example.com", |_| async { Ok(true) })
			.await
			.unwrap();
		assert!(result.allowed);
	}

	#[tokio::test]
	async fn plus_addressed_alias_is_allowed_when_base_mailbox_exists() {
		let queries = Arc::new(std::sync::Mutex::new(Vec::new()));
		let seen = queries.clone();
		let result = check_recipient_controller("hello+newsletter@example.com", move |email| {
			let seen = seen.clone();
			async move {
				let mut seen = seen.lock().unwrap();
				seen.push(email);
				// First lookup for the alias misses; the base address exists.
				Ok(seen.len() == 2)
			}
		})
		.await
		.unwrap();
		assert!(result.allowed);
		assert_eq!(
			*queries.lock().unwrap(),
			["hello+newsletter@example.com", "hello@example.com"]
		);
	}

	#[tokio::test]
	async fn neither_exact_nor_base_mailbox_is_refused() {
		let result = check_recipient_controller("unknown+tag@example.com", |_| async { Ok(false) })
			.await
			.unwrap();
		assert!(!result.allowed);
	}

	#[test]
	fn helpers() {
		assert_eq!(mask_address("a@b.com"), "***@b.com");
		assert_eq!(mask_address("nobody"), "***");
		assert_eq!(base_address("a+b@c.com").as_deref(), Some("a@c.com"));
		assert_eq!(base_address("a@c.com"), None);
		assert_eq!(base_address("+x@c.com").as_deref(), Some("@c.com"));
		assert_eq!(base_address("a+b@"), None);
	}

	// --- check-recipient-guard.test.ts -----------------------------------

	const SECRET: &str = "test-internal-secret-0123456789";

	fn guard(require_secret: bool) -> CheckRecipientGuardOptions<MemoryCounter> {
		CheckRecipientGuardOptions {
			store: MemoryCounter::default(),
			require_secret,
			max_misses: 3,
			window_seconds: 60,
			internal_secret: Some(SECRET.into()),
		}
	}

	/// Only hello@example.com exists. `x-forwarded-for` picks the IP as the
	/// shared client-IP policy does (one trusted proxy hop).
	async fn call(
		guard: &CheckRecipientGuardOptions<MemoryCounter>,
		email: &str,
		headers: &[(&'static str, &str)],
	) -> (u16, Option<CheckRecipientResponse>) {
		let lookups = AtomicUsize::new(0);
		let mut map = HeaderMap::new();
		map.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
		for (name, value) in headers {
			map.insert(*name, HeaderValue::from_str(value).unwrap());
		}
		let ip =
			reloop_service::middleware::client_ip::client_ip(&map, None).map(|ip| ip.to_string());
		let result = run(
			guard,
			&map,
			ip.as_deref(),
			CheckRecipientBody {
				email: email.into(),
			},
			|email| {
				lookups.fetch_add(1, Ordering::SeqCst);
				async move { Ok(email == "hello@example.com") }
			},
		)
		.await;
		match result {
			Ok(response) => (200, Some(response)),
			Err(error) => (error.status.as_u16(), None),
		}
	}

	#[tokio::test]
	async fn anonymous_callers_are_stopped_after_too_many_unknown_addresses() {
		let guard = guard(false);
		for name in ["a", "b", "c"] {
			assert_eq!(
				call(&guard, &format!("{name}@example.com"), &[]).await.0,
				200
			);
		}
		// Budget spent: even a real mailbox is not confirmed to this caller.
		assert_eq!(call(&guard, "hello@example.com", &[]).await.0, 429);
		// Another IP has its own budget.
		let other = call(
			&guard,
			"hello@example.com",
			&[("x-forwarded-for", "198.51.100.1")],
		)
		.await;
		assert_eq!(other.0, 200);
	}

	#[tokio::test]
	async fn lookups_of_real_mailboxes_do_not_use_up_the_budget() {
		let guard = guard(false);
		for _ in 0..10 {
			let (status, body) = call(&guard, "hello@example.com", &[]).await;
			assert_eq!(status, 200);
			assert_eq!(body, Some(CheckRecipientResponse { allowed: true }));
		}
	}

	#[tokio::test]
	async fn the_internal_secret_is_never_limited() {
		let guard = guard(false);
		for i in 0..10 {
			let (status, _) = call(
				&guard,
				&format!("nobody{i}@example.com"),
				&[("x-internal-secret", SECRET)],
			)
			.await;
			assert_eq!(status, 200);
		}
		assert!(guard.store.counts.lock().unwrap().is_empty());
	}

	#[tokio::test]
	async fn a_wrong_internal_secret_is_refused() {
		let guard = guard(false);
		let (status, _) = call(
			&guard,
			"hello@example.com",
			&[("x-internal-secret", "guess")],
		)
		.await;
		assert_eq!(status, 401);
	}

	#[tokio::test]
	async fn require_secret_refuses_anonymous_callers() {
		let guard = guard(true);
		assert_eq!(call(&guard, "hello@example.com", &[]).await.0, 401);
		let (status, _) = call(
			&guard,
			"hello@example.com",
			&[("x-internal-secret", SECRET)],
		)
		.await;
		assert_eq!(status, 200);
	}

	#[tokio::test]
	async fn the_route_answers_through_the_app() {
		use tower::ServiceExt;

		let state = crate::test_support::test_state();
		if !crate::test_support::db_reachable(&state).await {
			eprintln!("skipping: local Postgres not reachable");
			return;
		}
		let response = crate::test_support::router(state)
			.oneshot(
				axum::http::Request::post("/api/domain/v1/check-recipient")
					.header("content-type", "application/json")
					.header("user-agent", "test")
					.header("x-internal-secret", "test-internal-secret")
					.body(axum::body::Body::from(
						r#"{"email":"nobody-domtest@example.invalid"}"#,
					))
					.unwrap(),
			)
			.await
			.unwrap();
		assert_eq!(response.status(), 200);
		let body = axum::body::to_bytes(response.into_body(), 1 << 16)
			.await
			.unwrap();
		assert_eq!(&body[..], br#"{"allowed":false}"#);
	}
}
