//! Stripe-style `Idempotency-Key` for POST requests, a port of
//! `idempotencyPlugin` (`@reloop/auth/middleware/idempotency.ts`). Redis
//! keys, records and responses match the TS plugin, so Bun and Rust
//! replicas of a service can share them.
//!
//! - The first 2xx JSON response for a key is stored for 24 hours and
//!   replayed with `Idempotent-Replayed: true`, without running the handler.
//! - A retry while the first request is still running gets 409 with
//!   `retry-after: 1`; reusing a key with another body or path gets 422; a
//!   key over 255 characters gets 400.
//! - A non-2xx (or non-JSON) response releases the key so a corrected retry
//!   runs; so does a request that never finishes (client gone, panic).
//! - Keys are per credential: `idem:<key|session>:<sha256(cred)[..32]>:<sha256(key)>`.
//!   Requests without the header or without a credential are untouched,
//!   as are non-JSON bodies.
//! - Fails open: when Redis is slow or down the request just runs.
//! - Paths ending in one of `exclude_path_suffixes` (on the full path,
//!   trailing slashes trimmed) are skipped, e.g. routes that return a
//!   secret that must not be cached.
//!
//! Install it on the service's routes before [`crate::server::build`]:
//!
//! ```ignore
//! let routes = Idempotency::new(&redis)
//!     .exclude_path_suffixes(&["/webhook/v1"])
//!     .layer(app::router());
//! ```

mod fingerprint;

use std::{sync::Arc, time::Duration};

use axum::{
	Router,
	body::{Body, HttpBody},
	extract::{OriginalUri, Request, State},
	http::{HeaderMap, HeaderValue, Method, StatusCode, header::CONTENT_TYPE},
	middleware::{Next, from_fn_with_state},
	response::{IntoResponse, Response},
};
pub use fingerprint::{fingerprint, stable_stringify};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::normalized_path;
use crate::{
	auth::keys::{extract_api_key, extract_session_token, header, sha256_hex},
	cache::{Redis, RedisCache},
	error::ApiError,
};

pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";
pub const IDEMPOTENT_REPLAYED_HEADER: &str = "idempotent-replayed";
pub const IDEMPOTENCY_KEY_MAX_LENGTH: usize = 255;
/// How long a completed response can be replayed.
pub const IDEMPOTENCY_TTL_SECONDS: u64 = 24 * 60 * 60;
/// How long an in-flight request holds its key before a retry may take over.
pub const IN_FLIGHT_TTL_SECONDS: u64 = 120;
/// `RedisCache` prefix of the records.
pub const REDIS_PREFIX: &str = "idem";
const DOCS_LINK: &str = "https://reloop.sh/docs/api/idempotency";

/// Bodies larger than this are not fingerprinted (axum's default body
/// limit, which the handler applies anyway).
pub const DEFAULT_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Responses larger than this are not stored for replay.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// Each Redis step gets this long before the request runs without
/// idempotency (fail open), so a slow Redis cannot stall every POST.
const STORE_DEADLINE: Duration = Duration::from_millis(500);

/// What is stored under a key: `{"state":"pending","fingerprint":…}` while
/// the first request runs, then `{"state":"done","fingerprint":…,"status":…,"body":…}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum IdempotencyRecord {
	Pending {
		fingerprint: String,
	},
	Done {
		fingerprint: String,
		status: u16,
		#[serde(default)]
		body: Value,
	},
}

impl IdempotencyRecord {
	fn fingerprint(&self) -> &str {
		match self {
			Self::Pending { fingerprint } | Self::Done { fingerprint, .. } => fingerprint,
		}
	}
}

/// Where records live. [`RedisCache`] in services; tests use a map or a
/// broken store.
pub trait IdempotencyStore: Send + Sync + 'static {
	fn get(
		&self,
		key: &str,
	) -> impl Future<Output = anyhow::Result<Option<IdempotencyRecord>>> + Send;
	fn set(
		&self,
		key: &str,
		record: &IdempotencyRecord,
		ttl_seconds: u64,
	) -> impl Future<Output = anyhow::Result<()>> + Send;
	/// `SET NX EX`: true when this call created the key.
	fn set_if_absent(
		&self,
		key: &str,
		record: &IdempotencyRecord,
		ttl_seconds: u64,
	) -> impl Future<Output = anyhow::Result<bool>> + Send;
	fn delete(&self, key: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
}

impl IdempotencyStore for RedisCache {
	async fn get(&self, key: &str) -> anyhow::Result<Option<IdempotencyRecord>> {
		self.get_strict(key).await
	}

	async fn set(
		&self,
		key: &str,
		record: &IdempotencyRecord,
		ttl_seconds: u64,
	) -> anyhow::Result<()> {
		self.set_strict(key, record, Some(ttl_seconds)).await
	}

	async fn set_if_absent(
		&self,
		key: &str,
		record: &IdempotencyRecord,
		ttl_seconds: u64,
	) -> anyhow::Result<bool> {
		self.set_if_absent_strict(key, record, ttl_seconds).await
	}

	async fn delete(&self, key: &str) -> anyhow::Result<()> {
		self.delete_strict(key).await
	}
}

/// The middleware's settings. See the module docs.
pub struct Idempotency<S = RedisCache> {
	store: S,
	exclude_path_suffixes: Vec<String>,
	max_body_bytes: usize,
	max_response_bytes: usize,
}

impl Idempotency<RedisCache> {
	/// Records in Redis under `idem:*`, shared with the TS services.
	pub fn new(redis: &Redis) -> Self {
		Self::with_store(redis.cache(REDIS_PREFIX, IDEMPOTENCY_TTL_SECONDS))
	}
}

impl<S: IdempotencyStore> Idempotency<S> {
	pub fn with_store(store: S) -> Self {
		Self {
			store,
			exclude_path_suffixes: Vec::new(),
			max_body_bytes: DEFAULT_MAX_BODY_BYTES,
			max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
		}
	}

	/// Paths (the full path, with the `/api/<service>` prefix) ending in
	/// one of these are never handled, e.g. `"/webhook/v1"` for a create
	/// route that returns a secret.
	pub fn exclude_path_suffixes(mut self, suffixes: &[&str]) -> Self {
		self.exclude_path_suffixes = suffixes.iter().map(|s| s.to_string()).collect();
		self
	}

	pub fn max_body_bytes(mut self, bytes: usize) -> Self {
		self.max_body_bytes = bytes;
		self
	}

	pub fn max_response_bytes(mut self, bytes: usize) -> Self {
		self.max_response_bytes = bytes;
		self
	}

	/// Installs the middleware on every route of `router`.
	pub fn layer<St: Clone + Send + Sync + 'static>(self, router: Router<St>) -> Router<St> {
		router.route_layer(from_fn_with_state(Arc::new(self), idempotency::<S>))
	}
}

/// What the middleware does with a request, decided before any Redis call.
enum Plan {
	/// Not ours: run the handler untouched.
	Skip(Request),
	/// Answer right away (400 for an oversized key or body).
	Respond(Response),
	/// Claim `key` for this fingerprint.
	Claim {
		request: Request,
		key: String,
		fingerprint: String,
	},
}

/// The middleware. Use [`Idempotency::layer`] to install it.
pub async fn idempotency<S: IdempotencyStore>(
	State(config): State<Arc<Idempotency<S>>>,
	request: Request,
	next: Next,
) -> Response {
	let (request, key, fingerprint) = match plan(&config, request).await {
		Plan::Skip(request) => return next.run(request).await,
		Plan::Respond(response) => return response,
		Plan::Claim {
			request,
			key,
			fingerprint,
		} => (request, key, fingerprint),
	};

	let pending = IdempotencyRecord::Pending {
		fingerprint: fingerprint.clone(),
	};
	// TS reads first and then sets; claiming first gives the same outcomes
	// (the read only happens when the key exists) in one round trip.
	let claimed = tokio::time::timeout(STORE_DEADLINE, async {
		if config
			.store
			.set_if_absent(&key, &pending, IN_FLIGHT_TTL_SECONDS)
			.await?
		{
			return anyhow::Ok(Ok(()));
		}
		Ok(Err(config.store.get(&key).await?))
	})
	.await;

	let existing = match claimed {
		Ok(Ok(Ok(()))) => None,
		Ok(Ok(Err(record))) => Some(record),
		Ok(Err(error)) => {
			tracing::error!(error = %format!("{error:#}"), "Idempotency store error — failing open");
			return next.run(request).await;
		}
		Err(_) => {
			tracing::error!("Idempotency store timed out — failing open");
			return next.run(request).await;
		}
	};
	if let Some(record) = existing {
		return answer_existing(record.as_ref(), &fingerprint);
	}

	let mut claim = Claim {
		config: config.clone(),
		key: Some(key),
	};
	let response = next.run(request).await;
	finish(&mut claim, &config, fingerprint, response).await
}

/// Works out what to do with `request` (see [`Plan`]), reading the body
/// only when the request will actually be fingerprinted.
async fn plan<S: IdempotencyStore>(config: &Idempotency<S>, request: Request) -> Plan {
	if request.method() != Method::POST {
		return Plan::Skip(request);
	}
	let headers = request.headers();
	let Some(raw_key) = headers
		.get(IDEMPOTENCY_KEY_HEADER)
		.map(|v| js_trim(&latin1(v.as_bytes())).to_string())
		.filter(|k| !k.is_empty())
	else {
		return Plan::Skip(request);
	};

	// The full path, as the TS `new URL(request.url).pathname`.
	let uri = request
		.extensions()
		.get::<OriginalUri>()
		.map_or(request.uri(), |original| &original.0);
	let path = normalized_path(uri.path()).to_string();
	if config
		.exclude_path_suffixes
		.iter()
		.any(|suffix| path.ends_with(suffix.as_str()))
	{
		return Plan::Skip(request);
	}

	// Length in UTF-16 units, like the TS `rawKey.length`.
	if raw_key.encode_utf16().count() > IDEMPOTENCY_KEY_MAX_LENGTH {
		return Plan::Respond(
			error(
				400,
				"invalid_idempotency_key",
				"Invalid Idempotency-Key",
				&format!(
					"Idempotency-Key must be at most {IDEMPOTENCY_KEY_MAX_LENGTH} characters."
				),
				"Send a shorter unique key, such as a UUID.",
			)
			.into_response(),
		);
	}

	// Scoped per credential: this runs before the route's auth, so the
	// organization is not known yet.
	let Some(principal) = principal(headers) else {
		return Plan::Skip(request);
	};

	// Without a content type the body is not parsed (Elysia's `undefined`,
	// fingerprinted as null). Only JSON can be fingerprinted reliably:
	// binary and multipart uploads would all hash alike and replay each other.
	let content_type = header(headers, CONTENT_TYPE.as_str()).map(str::to_string);
	let body = match content_type {
		None => None,
		Some(content_type) if !content_type.contains("json") => return Plan::Skip(request),
		Some(_) => {
			let (parts, body) = request.into_parts();
			if body
				.size_hint()
				.upper()
				.is_some_and(|len| len > config.max_body_bytes as u64)
			{
				// Too big to buffer; the handler's own limit answers it.
				return Plan::Skip(Request::from_parts(parts, body));
			}
			let Ok(bytes) = axum::body::to_bytes(body, config.max_body_bytes).await else {
				return Plan::Respond(
					ApiError::new(413, "Request body too large")
						.why(format!(
							"Requests with an Idempotency-Key may carry at most {} bytes.",
							config.max_body_bytes
						))
						.fix("Send a smaller body.")
						.into_response(),
				);
			};
			let parsed = serde_json::from_slice::<Value>(&bytes);
			let request = Request::from_parts(parts, Body::from(bytes));
			match parsed {
				Ok(value) => return claim_plan(request, &principal, &raw_key, &path, Some(value)),
				// Empty or malformed JSON: the handler rejects it, like
				// Elysia's parser does before the TS plugin runs.
				Err(_) => return Plan::Skip(request),
			}
		}
	};
	claim_plan(request, &principal, &raw_key, &path, body)
}

fn claim_plan(
	request: Request,
	principal: &str,
	raw_key: &str,
	path: &str,
	body: Option<Value>,
) -> Plan {
	Plan::Claim {
		request,
		key: format!("{principal}:{}", sha256_hex(raw_key)),
		fingerprint: fingerprint(path, body.as_ref()),
	}
}

/// `key:<sha256(api key)[..32]>` or `session:<sha256(token)[..32]>`.
fn principal(headers: &HeaderMap) -> Option<String> {
	if let Some(api_key) = extract_api_key(headers) {
		return Some(format!("key:{}", &sha256_hex(&api_key)[..32]));
	}
	let session = extract_session_token(header(headers, "cookie"))?;
	Some(format!("session:{}", &sha256_hex(&session)[..32]))
}

/// The answer when the key already has a record.
fn answer_existing(record: Option<&IdempotencyRecord>, fingerprint: &str) -> Response {
	if let Some(record) = record
		&& record.fingerprint() != fingerprint
	{
		return error(
			422,
			"idempotency_key_reused",
			"Idempotency-Key reused with a different request",
			"This key was already used for a request with a different body or endpoint.",
			"Use a new Idempotency-Key for each distinct request; reuse a key only to retry the exact same request.",
		)
		.into_response();
	}
	if let Some(IdempotencyRecord::Done { status, body, .. }) = record {
		let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::OK);
		let mut response = (status, axum::Json(body)).into_response();
		response
			.headers_mut()
			.insert(IDEMPOTENT_REPLAYED_HEADER, HeaderValue::from_static("true"));
		return response;
	}
	let mut response = error(
		409,
		"idempotency_in_progress",
		"Request with this Idempotency-Key is still in progress",
		"An earlier request with the same key has not finished yet.",
		"Wait a moment and retry with the same key to get its result.",
	)
	.into_response();
	response
		.headers_mut()
		.insert("retry-after", HeaderValue::from_static("1"));
	response
}

/// Stores a replayable response, or releases the key.
async fn finish<S: IdempotencyStore>(
	claim: &mut Claim<S>,
	config: &Idempotency<S>,
	fingerprint: String,
	response: Response,
) -> Response {
	let replayable = response.status().is_success()
		&& header(response.headers(), CONTENT_TYPE.as_str()).is_some_and(|ct| ct.contains("json"))
		&& response
			.body()
			.size_hint()
			.upper()
			.is_some_and(|len| len <= config.max_response_bytes as u64);
	if !replayable {
		claim.release().await;
		return response;
	}

	let (parts, body) = response.into_parts();
	let bytes = match axum::body::to_bytes(body, config.max_response_bytes).await {
		Ok(bytes) => bytes,
		Err(error) => {
			// The body is gone; nothing sensible to send but an error.
			claim.release().await;
			return ApiError::internal(error).into_response();
		}
	};
	match serde_json::from_slice::<Value>(&bytes) {
		Ok(body) => {
			let record = IdempotencyRecord::Done {
				fingerprint,
				status: parts.status.as_u16(),
				body,
			};
			if let Some(key) = claim.key.take() {
				// Like the TS `RedisCache.set`, a failure is only logged: the
				// key then stays pending until it expires, which is safer
				// than letting a retry run the request twice.
				let stored = tokio::time::timeout(
					STORE_DEADLINE,
					config.store.set(&key, &record, IDEMPOTENCY_TTL_SECONDS),
				)
				.await;
				if !matches!(stored, Ok(Ok(()))) {
					tracing::error!("Idempotency store could not save a response");
				}
			}
		}
		Err(_) => claim.release().await,
	}
	Response::from_parts(parts, Body::from(bytes))
}

/// A claimed key. Released if the request ends without a stored response,
/// including when the handler panics or the client goes away (the future
/// is dropped), so the key is not locked for the in-flight TTL.
struct Claim<S: IdempotencyStore> {
	config: Arc<Idempotency<S>>,
	key: Option<String>,
}

impl<S: IdempotencyStore> Claim<S> {
	async fn release(&mut self) {
		if let Some(key) = self.key.take() {
			let deleted =
				tokio::time::timeout(STORE_DEADLINE, self.config.store.delete(&key)).await;
			if !matches!(deleted, Ok(Ok(()))) {
				tracing::error!("Idempotency store could not release a key");
			}
		}
	}
}

impl<S: IdempotencyStore> Drop for Claim<S> {
	fn drop(&mut self) {
		let Some(key) = self.key.take() else { return };
		let Ok(runtime) = tokio::runtime::Handle::try_current() else {
			return;
		};
		let config = self.config.clone();
		runtime.spawn(async move {
			let _ = tokio::time::timeout(STORE_DEADLINE, config.store.delete(&key)).await;
		});
	}
}

fn error(status: u16, code: &str, message: &str, why: &str, fix: &str) -> ApiError {
	ApiError::new(status, message)
		.code(code)
		.why(why)
		.fix(fix)
		.link(DOCS_LINK)
}

/// A header value as the Fetch API's `Headers.get` reads it: each byte one
/// character (ISO-8859-1), so the key hashes the same as in TS.
fn latin1(bytes: &[u8]) -> String {
	bytes.iter().map(|b| char::from(*b)).collect()
}

/// `String.prototype.trim` for the characters a header value can hold
/// (ISO-8859-1): ASCII whitespace and NBSP, but not NEL (U+0085), which
/// Rust's `trim` would also remove.
fn js_trim(s: &str) -> &str {
	s.trim_matches(|c| matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}'))
}

#[cfg(test)]
mod tests;
