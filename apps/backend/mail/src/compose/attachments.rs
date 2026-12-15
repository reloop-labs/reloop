//! `lib/resolve-attachments.ts`: turns request attachments into message
//! parts. Inline content is used as given; `path` attachments are loaded
//! from the upload service (`${BASE_URL}/api/upload`) or, for public URLs,
//! through `reloop_webhook_delivery::http::PinnedClient` (SSRF guard, pinned
//! DNS, no redirects, byte cap). Never from the mail server's disk.

use std::{
	future::Future,
	sync::{
		Arc, LazyLock,
		atomic::{AtomicI64, AtomicUsize, Ordering},
	},
	task::Poll,
	time::Duration,
};

use regex::Regex;
use reloop_service::ApiError;
use reloop_webhook_delivery::http::{
	Overflow, PinnedClient, PinnedError, PinnedRequest, PinnedResponse,
};
use serde_json::Value;

use super::size_gate::estimate_attachment_bytes;
use crate::js::js_trim;
use crate::{errors, models::AttachmentInput};

static UPLOAD_KEY_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?:^|/)(uploads/[0-9]{4}/[0-9]{2}/[A-Za-z0-9._-]+)$").unwrap());
static OVER_LIMIT_RE: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"exceeds [0-9]+ bytes").unwrap());

/// Fallback only: callers must pass the org's plan limit explicitly.
pub const DEFAULT_MAX_ATTACHMENT_BYTES: i64 = 10 * 1024 * 1024;
/// Whole-request deadline for one attachment fetch (headers and body).
pub const ATTACHMENT_FETCH_TIMEOUT_MS: u64 = 15_000;
/// Path attachments fetched at once per send, so one request can't fan out.
pub const ATTACHMENT_FETCH_CONCURRENCY: usize = 4;

const USER_AGENT: &str = "ReloopMail/1.0";

/// A part's body: inline string content is mailed as its UTF-8 text (as
/// nodemailer did with a string and no `encoding`); fetched files as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachmentContent {
	Text(String),
	Bytes(Vec<u8>),
}

impl AttachmentContent {
	pub(crate) fn bytes(&self) -> &[u8] {
		match self {
			Self::Text(text) => text.as_bytes(),
			Self::Bytes(bytes) => bytes,
		}
	}

	/// JS truthiness: `""` is falsy, any Buffer is truthy.
	pub(crate) fn truthy(&self) -> bool {
		match self {
			Self::Text(text) => !text.is_empty(),
			Self::Bytes(_) => true,
		}
	}
}

/// `MaterializedAttachment`: what the MIME builder gets. The body is shared
/// (the message and its Sent copy are built from the same bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedAttachment {
	pub filename: Option<String>,
	pub content: Arc<AttachmentContent>,
	pub content_type: Option<String>,
	pub cid: Option<String>,
}

/// `RemoteAttachmentStore`: `max_bytes` lowers the store's own cap for
/// this read. Errors are the JS `Error#message`.
pub trait RemoteAttachmentStore: Sync {
	fn get(
		&self,
		key: &str,
		max_bytes: Option<i64>,
	) -> impl Future<Output = Result<Vec<u8>, String>> + Send;
}

/// `PinnedTransport` (`requestPinned`).
pub trait PinnedTransport: Sync {
	fn request(
		&self,
		input: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send;
}

impl PinnedTransport for PinnedClient {
	fn request(
		&self,
		input: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send {
		PinnedClient::request(self, input)
	}
}

/// `s3KeyFromAttachmentPath`.
pub fn s3_key_from_attachment_path(path: &str) -> Option<String> {
	let trimmed = js_trim(path).split('?').next().unwrap_or("");
	let without_app_prefix = trimmed.strip_prefix("/app/").unwrap_or(trimmed);
	UPLOAD_KEY_RE
		.captures(without_app_prefix)
		.and_then(|c| c.get(1))
		.map(|m| m.as_str().to_string())
}

/// `/^https?:\/\//i`.
fn is_http_url(value: &str) -> bool {
	let value = js_trim(value).as_bytes();
	let lower =
		|n: usize| -> Vec<u8> { value.iter().take(n).map(u8::to_ascii_lowercase).collect() };
	lower(7) == b"http://" || lower(8) == b"https://"
}

/// `isPublicAttachmentUrl`: public HTTP(S) hosts only; never fetch local
/// MinIO / Docker URLs.
pub fn is_public_attachment_url(value: &str) -> bool {
	if !is_http_url(value) {
		return false;
	}
	// `new URL(value).hostname`: IPv6 keeps its brackets.
	let Ok(url) = reqwest::Url::parse(value) else {
		return false;
	};
	let Some(host) = url.host_str() else {
		return false;
	};
	let host = host.to_lowercase();
	!(host == "localhost"
		|| host == "127.0.0.1"
		|| host == "0.0.0.0"
		|| host == "::1"
		|| host.ends_with(".local")
		|| host.ends_with(".internal")
		|| host == "minio"
		|| host == "reloop-minio"
		|| host.ends_with(".localhost"))
}

/// Bun's `fetch` error messages, which the TS put in `why`.
pub(crate) fn fetch_error_message(error: reqwest::Error) -> String {
	if error.is_timeout() {
		"The operation timed out.".into()
	} else if error.is_connect() {
		"Unable to connect. Is the computer able to access the url?".into()
	} else {
		error.without_url().to_string()
	}
}

/// `readCapped`: reads a response body, aborting as soon as it passes
/// `max_bytes`.
async fn read_capped(response: reqwest::Response, max_bytes: i64) -> Result<Vec<u8>, String> {
	// `Number(response.headers.get("content-length"))`: missing is 0.
	let declared = response
		.headers()
		.get(reqwest::header::CONTENT_LENGTH)
		.and_then(|v| v.to_str().ok())
		.map(|v| js_trim(v).parse::<f64>().ok())
		.unwrap_or(Some(0.0));
	if let Some(declared) = declared
		&& declared.is_finite()
		&& declared > max_bytes as f64
	{
		return Err(format!(
			"Attachment exceeds {max_bytes} bytes ({})",
			declared as i64
		));
	}
	let mut body = Vec::new();
	let mut response = response;
	while let Some(chunk) = response.chunk().await.map_err(fetch_error_message)? {
		let total = body.len() as i64 + chunk.len() as i64;
		if total > max_bytes {
			return Err(format!("Attachment exceeds {max_bytes} bytes ({total})"));
		}
		body.extend_from_slice(&chunk);
	}
	Ok(body)
}

/// The upload service answers directly: a client that never follows a
/// redirect, so the internal secret or the caller's credentials never travel
/// across one (`redirect: "error"`).
fn upload_http_client() -> Result<&'static reqwest::Client, String> {
	static CLIENT: LazyLock<Result<reqwest::Client, String>> = LazyLock::new(|| {
		// Same dev TLS rule as `reloop_service::http::client()` (local mkcert
		// certificates).
		reloop_service::http::builder()
			.danger_accept_invalid_certs(reloop_service::config::is_explicit_development())
			.redirect(reqwest::redirect::Policy::none())
			.build()
			.map_err(|e| e.to_string())
	});
	CLIENT.as_ref().map_err(Clone::clone)
}

/// `fetchBytes`.
async fn fetch_bytes(
	http: &reqwest::Client,
	url: &str,
	headers: &[(&str, &str)],
	max_bytes: i64,
) -> Result<Vec<u8>, String> {
	let mut request = http
		.get(url)
		.timeout(Duration::from_millis(ATTACHMENT_FETCH_TIMEOUT_MS))
		.header("user-agent", USER_AGENT);
	for (name, value) in headers {
		request = request.header(*name, *value);
	}
	let response = request.send().await.map_err(fetch_error_message)?;
	let status = response.status().as_u16();
	if matches!(status, 301 | 302 | 303 | 307 | 308) {
		return Err(format!(
			"UnexpectedRedirect fetching \"{url}\". For more information, pass `verbose: true` in the second argument to fetch()"
		));
	}
	if !response.status().is_success() {
		return Err(format!("HTTP {status} fetching {url}"));
	}
	read_capped(response, max_bytes).await
}

/// `fetchPublicAttachment`.
pub async fn fetch_public_attachment<T: PinnedTransport>(
	url: &str,
	transport: &T,
	max_bytes: i64,
) -> Result<Vec<u8>, String> {
	if !is_public_attachment_url(url) {
		return Err(format!(
			"attachment URL is not a public http(s) address: {url}"
		));
	}
	// The pinned client applies the SSRF guard (public addresses only,
	// pinned DNS, no redirects) and stops reading past max_bytes. The
	// overall deadline is enforced here as well.
	let mut input = PinnedRequest::get(url);
	input.allow_http = true;
	input.max_bytes = usize::try_from(max_bytes).unwrap_or(0);
	// Never mail a silently truncated file.
	input.on_overflow = Overflow::Error;
	input.timeout = Duration::from_millis(ATTACHMENT_FETCH_TIMEOUT_MS);
	input.headers = vec![("user-agent".into(), USER_AGENT.into())];
	let response = match tokio::time::timeout(input.timeout, transport.request(input)).await {
		Err(_) => {
			return Err(format!(
				"Attachment fetch timed out after {ATTACHMENT_FETCH_TIMEOUT_MS}ms"
			));
		}
		Ok(result) => result.map_err(|e| e.message)?,
	};
	if !(200..300).contains(&response.status) {
		return Err(format!("HTTP {} fetching {url}", response.status));
	}
	Ok(response.body_bytes)
}

/// `UploadServiceStoreOptions`.
#[derive(Debug, Clone, Default)]
pub struct UploadServiceStoreOptions<'a> {
	pub cookie: Option<&'a str>,
	pub api_key: Option<&'a str>,
	pub internal_secret: Option<&'a str>,
	pub user_id: Option<&'a str>,
	pub organization_id: Option<&'a str>,
	/// Per-plan cap (`organization_plan.max_attachment_bytes`).
	pub max_bytes: Option<i64>,
	/// `${BASE_URL}/api/upload` (tests point it elsewhere).
	pub base_url: String,
}

/// `createUploadServiceStore`'s store.
#[derive(Debug, Clone)]
pub struct UploadServiceStore {
	base_url: String,
	cookie: String,
	api_key: String,
	internal_secret: String,
	user_id: String,
	organization_id: String,
	has_internal_auth: bool,
	max_bytes: i64,
}

/// `${BASE_URL}/api/upload`.
pub fn upload_service_url(base_url: &str) -> String {
	format!("{}/api/upload", base_url.trim_end_matches('/'))
}

/// `createUploadServiceStore`.
pub fn create_upload_service_store(opts: UploadServiceStoreOptions<'_>) -> UploadServiceStore {
	let clean = |v: Option<&str>| js_trim(v.unwrap_or("")).to_string();
	let internal_secret = clean(opts.internal_secret);
	let user_id = clean(opts.user_id);
	let organization_id = clean(opts.organization_id);
	UploadServiceStore {
		base_url: opts.base_url.trim_end_matches('/').to_string(),
		cookie: clean(opts.cookie),
		api_key: clean(opts.api_key),
		has_internal_auth: !internal_secret.is_empty()
			&& !user_id.is_empty()
			&& !organization_id.is_empty(),
		internal_secret,
		user_id,
		organization_id,
		max_bytes: opts.max_bytes.unwrap_or(DEFAULT_MAX_ATTACHMENT_BYTES),
	}
}

impl RemoteAttachmentStore for UploadServiceStore {
	async fn get(&self, key: &str, read_cap: Option<i64>) -> Result<Vec<u8>, String> {
		if self.cookie.is_empty() && self.api_key.is_empty() && !self.has_internal_auth {
			return Err("Upload service request is missing the session cookie (or API key)".into());
		}
		let url = format!(
			"{}/v1/files/content?path={}",
			self.base_url,
			encode_uri_component(key)
		);
		let mut headers: Vec<(&str, &str)> = Vec::new();
		if !self.cookie.is_empty() {
			headers.push(("cookie", &self.cookie));
		}
		if !self.api_key.is_empty() {
			headers.push(("x-api-key", &self.api_key));
		}
		if self.has_internal_auth {
			headers.push(("x-internal-secret", &self.internal_secret));
			headers.push(("x-user-id", &self.user_id));
			headers.push(("x-organization-id", &self.organization_id));
		}
		let cap = match read_cap {
			None => self.max_bytes,
			Some(cap) => self.max_bytes.min(cap),
		};
		fetch_bytes(upload_http_client()?, &url, &headers, cap).await
	}
}

/// JS `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
	const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
		.remove(b'-')
		.remove(b'_')
		.remove(b'.')
		.remove(b'!')
		.remove(b'~')
		.remove(b'*')
		.remove(b'\'')
		.remove(b'(')
		.remove(b')');
	percent_encoding::utf8_percent_encode(value, SET).to_string()
}

/// `loadPathBytes`.
async fn load_path_bytes<S: RemoteAttachmentStore, T: PinnedTransport>(
	path: &str,
	store: &S,
	transport: &T,
	max_bytes: i64,
) -> Result<Vec<u8>, String> {
	if let Some(key) = s3_key_from_attachment_path(path) {
		return match store.get(&key, Some(max_bytes)).await {
			Ok(bytes) => Ok(bytes),
			Err(_) if is_public_attachment_url(path) => {
				fetch_public_attachment(path, transport, max_bytes).await
			}
			Err(error) => Err(error),
		};
	}
	if is_public_attachment_url(path) {
		return fetch_public_attachment(path, transport, max_bytes).await;
	}
	Err("attachment path must be an upload key or a public URL".into())
}

/// `{ maxBytes, planId }`.
#[derive(Debug, Clone, Default)]
pub struct MaterializeOptions<'a> {
	pub max_bytes: Option<i64>,
	pub plan_id: Option<&'a str>,
}

/// `hasContent`: neither missing, `null` nor `""`.
fn has_content(att: &AttachmentInput) -> bool {
	!matches!(att.content, None | Some(Value::Null))
		&& att.content.as_ref().and_then(Value::as_str) != Some("")
}

/// `materializeAttachments`: turns request attachments into message parts.
///
/// `max_bytes` is the plan limit, which applies per file AND to all
/// attachments of the send combined (see `size_gate`). Inline content is
/// sized up front; path attachments are only known once fetched, so the
/// running total is enforced here and each fetch is capped at what is left
/// of the budget. Fetches run at most [`ATTACHMENT_FETCH_CONCURRENCY`] at a
/// time, each under a deadline; the first failure fails the send.
pub async fn materialize_attachments<S: RemoteAttachmentStore, T: PinnedTransport>(
	attachments: &[AttachmentInput],
	store: &S,
	transport: &T,
	opts: MaterializeOptions<'_>,
) -> Result<Vec<MaterializedAttachment>, ApiError> {
	let max_bytes = opts.max_bytes.unwrap_or(DEFAULT_MAX_ATTACHMENT_BYTES);
	let plan_id = opts.plan_id.unwrap_or("unknown");
	let too_large = |filename: &str, actual_bytes: i64| {
		errors::attachment_too_large(filename, actual_bytes, max_bytes, plan_id)
	};

	// Inline content counts against the combined budget first.
	let mut inline_total = 0;
	for att in attachments {
		if !has_content(att) {
			continue;
		}
		// Only strings are mailed. nodemailer would read an object's `path`
		// from local disk or fetch its `href` unguarded.
		if !matches!(att.content, Some(Value::String(_))) {
			return Err(errors::attachment_load_failed(
				att.filename.as_deref().unwrap_or("(unnamed)"),
				"attachment content must be a string (base64 or text)",
			));
		}
		inline_total += estimate_attachment_bytes(att.content.as_ref()).unwrap_or(0);
	}
	if inline_total > max_bytes {
		return Err(too_large("all attachments combined", inline_total));
	}
	let total_bytes = AtomicI64::new(inline_total);
	let budget = Budget {
		max_bytes,
		plan_id,
		total_bytes: &total_bytes,
	};

	// `mapLimit`: workers take the next attachment in turn, at most 4 in
	// flight, results in request order. Every worker starts its first
	// attachment before the first failure is seen (as the JS workers ran up
	// to their first `await`); the first failure wins.
	let next = AtomicUsize::new(0);
	let workers = attachments.len().min(ATTACHMENT_FETCH_CONCURRENCY);
	let mut running: Vec<_> = (0..workers)
		.map(|_| Box::pin(worker(&next, attachments, store, transport, budget)))
		.collect();
	let mut finished: Vec<Option<Vec<(usize, MaterializedAttachment)>>> = vec![None; workers];
	std::future::poll_fn(|cx| {
		let mut first_error = None;
		let mut pending = false;
		for (slot, worker) in finished.iter_mut().zip(running.iter_mut()) {
			if slot.is_some() {
				continue;
			}
			match worker.as_mut().poll(cx) {
				Poll::Ready(Ok(done)) => *slot = Some(done),
				Poll::Ready(Err(error)) => {
					first_error.get_or_insert(error);
				}
				Poll::Pending => pending = true,
			}
		}
		match first_error {
			Some(error) => Poll::Ready(Err(error)),
			None if pending => Poll::Pending,
			None => Poll::Ready(Ok(())),
		}
	})
	.await?;
	let mut results: Vec<(usize, MaterializedAttachment)> =
		finished.into_iter().flatten().flatten().collect();
	results.sort_by_key(|(index, _)| *index);
	Ok(results.into_iter().map(|(_, att)| att).collect())
}

/// One `mapLimit` worker: materializes attachments until none are left.
async fn worker<S: RemoteAttachmentStore, T: PinnedTransport>(
	next: &AtomicUsize,
	attachments: &[AttachmentInput],
	store: &S,
	transport: &T,
	budget: Budget<'_>,
) -> Result<Vec<(usize, MaterializedAttachment)>, ApiError> {
	let mut done = Vec::new();
	loop {
		let index = next.fetch_add(1, Ordering::SeqCst);
		let Some(att) = attachments.get(index) else {
			return Ok(done);
		};
		done.push(materialize_one(index, att, store, transport, budget).await?);
	}
}

/// The send's attachment budget, shared by the concurrent fetches.
#[derive(Clone, Copy)]
struct Budget<'b> {
	max_bytes: i64,
	plan_id: &'b str,
	total_bytes: &'b AtomicI64,
}

impl Budget<'_> {
	fn too_large(&self, filename: &str, actual_bytes: i64) -> ApiError {
		errors::attachment_too_large(filename, actual_bytes, self.max_bytes, self.plan_id)
	}
}

/// One attachment of [`materialize_attachments`]: `(index, part)`.
async fn materialize_one<S: RemoteAttachmentStore, T: PinnedTransport>(
	index: usize,
	att: &AttachmentInput,
	store: &S,
	transport: &T,
	budget: Budget<'_>,
) -> Result<(usize, MaterializedAttachment), ApiError> {
	let max_bytes = budget.max_bytes;
	let done = |content: AttachmentContent| {
		Ok((
			index,
			MaterializedAttachment {
				filename: att.filename.clone(),
				content: Arc::new(content),
				content_type: att.content_type.clone(),
				cid: att.content_id.clone(),
			},
		))
	};
	if has_content(att) {
		let Some(Value::String(content)) = &att.content else {
			unreachable!("non-string content was rejected up front");
		};
		let size = content.len() as i64;
		if size > max_bytes {
			return Err(budget.too_large(att.filename.as_deref().unwrap_or("(unnamed)"), size));
		}
		return done(AttachmentContent::Text(content.clone()));
	}

	let Some(path) = att.path.as_deref().filter(|p| !p.is_empty()) else {
		return Err(errors::attachment_load_failed(
			att.filename.as_deref().unwrap_or("(unnamed)"),
			"attachment is missing both content and path",
		));
	};
	let name = att.filename.as_deref().unwrap_or(path);

	// Never fetch more than what is left of the send's budget.
	let remaining = max_bytes - budget.total_bytes.load(Ordering::SeqCst);
	if remaining <= 0 {
		return Err(budget.too_large("all attachments combined", max_bytes + 1));
	}
	match load_path_bytes(path, store, transport, remaining).await {
		Ok(content) => {
			let len = content.len() as i64;
			let total = budget.total_bytes.fetch_add(len, Ordering::SeqCst) + len;
			// Plan-limit 413s pass through as they are.
			if len > max_bytes {
				return Err(budget.too_large(name, len));
			}
			if total > max_bytes {
				return Err(budget.too_large("all attachments combined", total));
			}
			done(AttachmentContent::Bytes(content))
		}
		Err(reason) => {
			if OVER_LIMIT_RE.is_match(&reason) {
				let filename = if remaining < max_bytes {
					"all attachments combined"
				} else {
					name
				};
				return Err(budget.too_large(filename, max_bytes + 1));
			}
			Err(errors::attachment_load_failed(path, &reason))
		}
	}
}

#[cfg(test)]
mod tests {
	use std::sync::{
		Mutex,
		atomic::{AtomicUsize, Ordering},
	};

	use axum::{
		Router,
		body::Body,
		http::{HeaderMap, StatusCode},
		response::IntoResponse,
		routing::get,
	};
	use base64::{Engine, engine::general_purpose::STANDARD};
	use futures_util::{StreamExt, stream};
	use reloop_webhook_delivery::http::ErrorKind;
	use serde_json::json;

	use super::*;

	const PDF_BYTES: &[u8] = b"%PDF-1.4 test attachment";
	const KB: i64 = 1024;

	fn key(n: usize) -> String {
		format!("uploads/2026/08/file{n}.pdf")
	}

	type StoreFn = Box<dyn Fn(&str, Option<i64>) -> Result<Vec<u8>, String> + Send + Sync>;

	/// A store answering with `f(key, max_bytes)` and recording the caps.
	struct FnStore {
		f: StoreFn,
		caps: Mutex<Vec<Option<i64>>>,
	}

	impl FnStore {
		fn new(
			f: impl Fn(&str, Option<i64>) -> Result<Vec<u8>, String> + Send + Sync + 'static,
		) -> Self {
			Self {
				f: Box::new(f),
				caps: Mutex::new(Vec::new()),
			}
		}
	}

	impl RemoteAttachmentStore for FnStore {
		async fn get(&self, key: &str, max_bytes: Option<i64>) -> Result<Vec<u8>, String> {
			self.caps.lock().unwrap().push(max_bytes);
			(self.f)(key, max_bytes)
		}
	}

	fn failing_store() -> FnStore {
		FnStore::new(|_: &str, _: Option<i64>| Err("storage should not be called".to_string()))
	}

	/// `sizedStore(size)`: `size` bytes per key, refusing past the cap.
	fn sized_store(size: i64) -> FnStore {
		FnStore::new(move |_: &str, max_bytes: Option<i64>| {
			if let Some(max) = max_bytes
				&& size > max
			{
				return Err(format!("Attachment exceeds {max} bytes ({size})"));
			}
			Ok(vec![0; size as usize])
		})
	}

	/// A transport answering every request with `status` and `body`.
	struct FakeTransport {
		status: u16,
		body: Vec<u8>,
		seen: Mutex<Vec<PinnedRequest>>,
	}

	impl PinnedTransport for FakeTransport {
		async fn request(&self, input: PinnedRequest) -> Result<PinnedResponse, PinnedError> {
			self.seen.lock().unwrap().push(input);
			Ok(PinnedResponse {
				status: self.status,
				headers: Vec::new(),
				body: String::new(),
				body_bytes: self.body.clone(),
				truncated: false,
				duration_ms: 1,
				remote_addr: None,
			})
		}
	}

	fn fake(status: u16, body: Vec<u8>) -> FakeTransport {
		FakeTransport {
			status,
			body,
			seen: Mutex::new(Vec::new()),
		}
	}

	fn path_att(filename: &str, path: &str) -> AttachmentInput {
		AttachmentInput {
			filename: Some(filename.into()),
			path: Some(path.into()),
			..Default::default()
		}
	}

	async fn materialize_default<S: RemoteAttachmentStore>(
		attachments: &[AttachmentInput],
		store: &S,
	) -> Result<Vec<MaterializedAttachment>, ApiError> {
		materialize_attachments(
			attachments,
			store,
			PinnedClient::shared(),
			MaterializeOptions::default(),
		)
		.await
	}

	// ── test/resolve-attachments.test.ts ──

	#[test]
	fn rejects_local_minio_and_docker_hosts() {
		assert!(!is_public_attachment_url(
			"http://localhost:9010/reloop-uploads/uploads/2026/08/a.png"
		));
		assert!(!is_public_attachment_url(
			"http://127.0.0.1:9010/reloop-uploads/a.png"
		));
		assert!(!is_public_attachment_url(
			"http://minio:9000/reloop-uploads/uploads/2026/08/a.png"
		));
	}

	#[test]
	fn allows_public_object_urls() {
		assert!(is_public_attachment_url(
			"https://s3.reloop.sh/reloop/uploads/2026/08/a.png"
		));
		// `new URL("http://[::1]/").hostname` keeps the brackets.
		assert!(is_public_attachment_url("http://[::1]/"));
		assert!(!is_public_attachment_url("ftp://example.com/a"));
	}

	#[test]
	fn extracts_upload_keys_from_relative_docker_and_public_urls() {
		let k = "uploads/2026/08/ny98eiiwx0rri30is799mkxk.pdf";
		assert_eq!(s3_key_from_attachment_path(k).as_deref(), Some(k));
		assert_eq!(
			s3_key_from_attachment_path(&format!("/app/{k}")).as_deref(),
			Some(k)
		);
		assert_eq!(
			s3_key_from_attachment_path(&format!("https://s3.reloop.sh/reloop/{k}")).as_deref(),
			Some(k)
		);
		assert_eq!(
			s3_key_from_attachment_path(&format!("http://localhost:9010/reloop-uploads/{k}"))
				.as_deref(),
			Some(k)
		);
		assert_eq!(
			s3_key_from_attachment_path(&format!("{k}?X-Amz-Signature=1")).as_deref(),
			Some(k)
		);
	}

	#[test]
	fn returns_none_for_unrelated_paths() {
		assert_eq!(s3_key_from_attachment_path("/tmp/invoice.pdf"), None);
		assert_eq!(
			s3_key_from_attachment_path("https://example.com/file.pdf"),
			None
		);
	}

	#[tokio::test]
	async fn loads_s3_object_keys_instead_of_opening_them_as_local_files() {
		let k = "uploads/2026/08/ny98eiiwx0rri30is799mkxk.pdf";
		let store = FnStore::new(move |object_key: &str, _: Option<i64>| {
			assert_eq!(object_key, k);
			Ok(PDF_BYTES.to_vec())
		});
		let resolved = materialize_default(
			&[AttachmentInput {
				filename: Some("invoice.pdf".into()),
				path: Some(k.into()),
				content_type: Some("application/pdf".into()),
				..Default::default()
			}],
			&store,
		)
		.await
		.unwrap();
		assert_eq!(resolved.len(), 1);
		assert_eq!(
			*resolved[0].content,
			AttachmentContent::Bytes(PDF_BYTES.to_vec())
		);

		let built = crate::compose::mime::compose_for_test(
			"a@example.com",
			"b@example.com",
			"Invoice",
			"attached",
			resolved,
		);
		assert!(!built.contains("ENOENT"));
		assert!(built.contains("invoice.pdf"));
		assert!(built.contains("application/pdf"));
	}

	#[tokio::test]
	async fn treats_docker_app_uploads_paths_as_s3_keys() {
		let store = FnStore::new(|_: &str, _: Option<i64>| Ok(PDF_BYTES.to_vec()));
		let resolved = materialize_default(
			&[path_att(
				"invoice.pdf",
				"/app/uploads/2026/08/ny98eiiwx0rri30is799mkxk.pdf",
			)],
			&store,
		)
		.await
		.unwrap();
		assert_eq!(
			*resolved[0].content,
			AttachmentContent::Bytes(PDF_BYTES.to_vec())
		);
	}

	#[tokio::test]
	async fn keeps_inline_content_and_does_not_hit_storage() {
		let resolved = materialize_default(
			&[AttachmentInput {
				filename: Some("note.txt".into()),
				content: Some(json!("hello")),
				content_type: Some("text/plain".into()),
				..Default::default()
			}],
			&failing_store(),
		)
		.await
		.unwrap();
		assert_eq!(
			*resolved[0].content,
			AttachmentContent::Text("hello".into())
		);
	}

	#[tokio::test]
	async fn never_reads_local_files_even_ones_that_exist() {
		let dir = std::env::temp_dir().join(format!("reloop-mail-att-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let file = dir.join("local.txt");
		std::fs::write(&file, "from-disk").unwrap();
		for path in [file.to_str().unwrap(), "/proc/self/environ"] {
			let err = materialize_default(&[path_att("env.txt", path)], &failing_store())
				.await
				.unwrap_err();
			assert!(
				err.body
					.why
					.as_deref()
					.unwrap()
					.contains("upload key or a public URL")
			);
		}
		std::fs::remove_dir_all(&dir).ok();
	}

	#[tokio::test]
	async fn rejects_public_looking_urls_that_point_at_private_or_metadata_addresses() {
		for url in [
			"http://10.0.0.5:6379/",
			"http://169.254.169.254/latest/meta-data/",
			"http://192.168.1.1/",
			"http://[::1]/",
		] {
			let err = materialize_default(&[path_att("x", url)], &sized_store(0))
				.await
				.unwrap_err();
			assert!(
				err.body.why.as_deref().unwrap().contains("blocked"),
				"{url}: {:?}",
				err.body.why
			);
		}
	}

	#[tokio::test]
	async fn does_not_follow_redirects_from_public_attachment_urls() {
		let err = materialize_attachments(
			&[path_att("x", "http://1.1.1.1/file.pdf")],
			&sized_store(0),
			&fake(302, Vec::new()),
			MaterializeOptions::default(),
		)
		.await
		.unwrap_err();
		assert!(err.body.why.as_deref().unwrap().contains("HTTP 302"));
	}

	#[tokio::test]
	async fn does_not_fetch_local_minio_urls_when_the_upload_store_fails() {
		let store = FnStore::new(|_: &str, _: Option<i64>| {
			Err("Upload service request is missing the session cookie (or API key)".to_string())
		});
		let err = materialize_default(
			&[AttachmentInput {
				filename: Some("photo.png".into()),
				path: Some(
					"http://localhost:9010/reloop-uploads/uploads/2026/08/ny98eiiwx0rri30is799mkxk.png"
						.into(),
				),
				content_type: Some("image/png".into()),
				..Default::default()
			}],
			&store,
		)
		.await
		.unwrap_err();
		assert_eq!(err.body.message, "Attachment could not be loaded");
	}

	#[tokio::test]
	async fn throws_a_load_error_instead_of_raw_enoent_when_the_object_is_missing() {
		let store = FnStore::new(|_: &str, _: Option<i64>| {
			Err("The specified key does not exist.".to_string())
		});
		let err = materialize_default(
			&[path_att(
				"missing.pdf",
				"uploads/2026/08/does-not-exist.pdf",
			)],
			&store,
		)
		.await
		.unwrap_err();
		assert_eq!(err.body.message, "Attachment could not be loaded");
	}

	// ── test/attachment-budget.test.ts ──

	#[tokio::test]
	async fn two_path_files_each_under_the_limit_but_over_it_together_are_413() {
		let err = materialize_attachments(
			&[path_att("a.pdf", &key(1)), path_att("b.pdf", &key(2))],
			&sized_store(600 * KB),
			PinnedClient::shared(),
			MaterializeOptions {
				max_bytes: Some(1024 * KB),
				plan_id: Some("free"),
			},
		)
		.await
		.unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
	}

	#[tokio::test]
	async fn path_fetches_are_capped_at_what_inline_content_left_of_the_budget() {
		let store = sized_store(200 * KB);
		let inline = STANDARD.encode(vec![0u8; 900 * 1024]);
		let err = materialize_attachments(
			&[
				AttachmentInput {
					filename: Some("inline.bin".into()),
					content: Some(json!(inline)),
					..Default::default()
				},
				path_att("b.pdf", &key(2)),
			],
			&store,
			PinnedClient::shared(),
			MaterializeOptions {
				max_bytes: Some(1024 * KB),
				plan_id: Some("free"),
			},
		)
		.await
		.unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
		assert_eq!(*store.caps.lock().unwrap(), vec![Some(124 * KB)]);
	}

	#[tokio::test]
	async fn public_url_fetches_get_the_remaining_budget_a_deadline_and_no_truncation() {
		let transport = fake(200, vec![0; 10]);
		materialize_attachments(
			&[
				AttachmentInput {
					filename: Some("a.txt".into()),
					content: Some(json!("!".repeat(100))),
					..Default::default()
				},
				path_att("b.pdf", "https://files.customer.org/b.pdf"),
			],
			&sized_store(0),
			&transport,
			MaterializeOptions {
				max_bytes: Some(1000),
				plan_id: Some("free"),
			},
		)
		.await
		.unwrap();
		let seen = transport.seen.lock().unwrap();
		assert_eq!(seen[0].max_bytes, 900);
		assert_eq!(seen[0].on_overflow, Overflow::Error);
		assert_eq!(
			seen[0].timeout,
			Duration::from_millis(ATTACHMENT_FETCH_TIMEOUT_MS)
		);
		assert!(seen[0].allow_http);
	}

	#[tokio::test]
	async fn fetches_run_with_bounded_concurrency() {
		struct SlowStore {
			in_flight: AtomicUsize,
			peak: AtomicUsize,
		}
		impl RemoteAttachmentStore for SlowStore {
			async fn get(&self, _: &str, _: Option<i64>) -> Result<Vec<u8>, String> {
				let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
				self.peak.fetch_max(now, Ordering::SeqCst);
				tokio::time::sleep(Duration::from_millis(5)).await;
				self.in_flight.fetch_sub(1, Ordering::SeqCst);
				Ok(vec![1])
			}
		}
		let store = SlowStore {
			in_flight: AtomicUsize::new(0),
			peak: AtomicUsize::new(0),
		};
		let attachments: Vec<AttachmentInput> = (0..12)
			.map(|i| path_att(&format!("f{i}.pdf"), &key(i)))
			.collect();
		let out = materialize_attachments(
			&attachments,
			&store,
			PinnedClient::shared(),
			MaterializeOptions {
				max_bytes: Some(1024 * KB),
				plan_id: None,
			},
		)
		.await
		.unwrap();
		assert_eq!(out.len(), 12);
		assert_eq!(out[3].filename.as_deref(), Some("f3.pdf"));
		assert!(store.peak.load(Ordering::SeqCst) <= ATTACHMENT_FETCH_CONCURRENCY);
		assert!(store.peak.load(Ordering::SeqCst) > 1);
	}

	#[tokio::test]
	async fn non_string_content_is_rejected() {
		for content in [
			json!({"path": "/etc/passwd"}),
			json!({"href": "http://10.0.0.1/"}),
		] {
			let err = materialize_default(
				&[AttachmentInput {
					filename: Some("x.txt".into()),
					content: Some(content),
					..Default::default()
				}],
				&sized_store(0),
			)
			.await
			.unwrap_err();
			assert_eq!(err.status.as_u16(), 400);
		}
	}

	#[tokio::test]
	async fn missing_content_and_path_is_a_load_error() {
		let err = materialize_default(
			&[AttachmentInput {
				filename: Some("x.txt".into()),
				content: Some(json!("")),
				..Default::default()
			}],
			&sized_store(0),
		)
		.await
		.unwrap_err();
		assert_eq!(
			err.body.why.as_deref(),
			Some("Could not read attachment 'x.txt': attachment is missing both content and path")
		);
	}

	#[tokio::test]
	async fn pinned_errors_keep_their_detailed_message() {
		struct Refusing;
		impl PinnedTransport for Refusing {
			async fn request(&self, _: PinnedRequest) -> Result<PinnedResponse, PinnedError> {
				Err(PinnedError {
					kind: ErrorKind::Network,
					message: "Response exceeds 5 bytes".into(),
					duration_ms: 1,
				})
			}
		}
		// Over the cap: a plan 413 naming the file (nothing inline counted).
		let err = materialize_attachments(
			&[path_att("b.pdf", "https://files.customer.org/b.pdf")],
			&sized_store(0),
			&Refusing,
			MaterializeOptions {
				max_bytes: Some(5),
				plan_id: Some("free"),
			},
		)
		.await
		.unwrap_err();
		assert_eq!(err.status.as_u16(), 413);
		assert!(
			err.body
				.why
				.as_deref()
				.unwrap()
				.starts_with("Attachment 'b.pdf'")
		);
	}

	// ── test/upload-service-store.test.ts and the upload reads of
	// attachment-budget.test.ts, against a local HTTP server ──

	type Seen = Arc<Mutex<Vec<HeaderMap>>>;

	async fn serve(router: Router) -> String {
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		tokio::spawn(async move {
			axum::serve(listener, router).await.ok();
		});
		format!("http://{addr}/api/upload")
	}

	fn auth_opts(base_url: String) -> UploadServiceStoreOptions<'static> {
		UploadServiceStoreOptions {
			internal_secret: Some("s"),
			user_id: Some("u"),
			organization_id: Some("o"),
			base_url,
			..Default::default()
		}
	}

	async fn recording_server(status: StatusCode, body: &'static [u8]) -> (String, Seen) {
		let seen: Seen = Arc::default();
		let record = seen.clone();
		let router = Router::new().route(
			"/api/upload/v1/files/content",
			get(move |headers: HeaderMap, uri: axum::http::Uri| {
				let record = record.clone();
				async move {
					assert_eq!(
						uri.query(),
						Some("path=uploads%2F2026%2F08%2Fny98eiiwx0rri30is799mkxk.pdf")
					);
					record.lock().unwrap().push(headers);
					(status, body)
				}
			}),
		);
		(serve(router).await, seen)
	}

	const KEY: &str = "uploads/2026/08/ny98eiiwx0rri30is799mkxk.pdf";
	const UPLOAD_PDF: &[u8] = b"%PDF-1.4 via upload service";

	#[tokio::test]
	async fn loads_attachment_bytes_from_the_upload_service() {
		let (base_url, seen) = recording_server(StatusCode::OK, UPLOAD_PDF).await;
		let store = create_upload_service_store(UploadServiceStoreOptions {
			cookie: Some("reloop.session_token=abc"),
			base_url,
			..Default::default()
		});
		assert_eq!(store.get(KEY, None).await.unwrap(), UPLOAD_PDF);
		let seen = seen.lock().unwrap();
		assert_eq!(seen.len(), 1);
		assert_eq!(seen[0]["cookie"], "reloop.session_token=abc");
		assert_eq!(seen[0]["user-agent"], "ReloopMail/1.0");
		assert!(seen[0].get("x-internal-secret").is_none());
	}

	#[tokio::test]
	async fn forwards_internal_service_auth_when_there_is_no_cookie() {
		let (base_url, seen) = recording_server(StatusCode::OK, UPLOAD_PDF).await;
		let store = create_upload_service_store(UploadServiceStoreOptions {
			internal_secret: Some("reloop-internal"),
			user_id: Some("user_1"),
			organization_id: Some("org_1"),
			base_url,
			..Default::default()
		});
		assert_eq!(store.get(KEY, None).await.unwrap(), UPLOAD_PDF);
		let seen = seen.lock().unwrap();
		assert_eq!(seen[0]["x-internal-secret"], "reloop-internal");
		assert_eq!(seen[0]["x-user-id"], "user_1");
		assert_eq!(seen[0]["x-organization-id"], "org_1");
		assert!(seen[0].get("cookie").is_none());
	}

	#[tokio::test]
	async fn forwards_the_api_key_when_there_is_no_cookie() {
		let (base_url, seen) = recording_server(StatusCode::OK, UPLOAD_PDF).await;
		let store = create_upload_service_store(UploadServiceStoreOptions {
			api_key: Some("re_test"),
			base_url,
			..Default::default()
		});
		assert_eq!(store.get(KEY, None).await.unwrap(), UPLOAD_PDF);
		let seen = seen.lock().unwrap();
		assert_eq!(seen[0]["x-api-key"], "re_test");
		assert!(seen[0].get("cookie").is_none());
	}

	#[tokio::test]
	async fn surfaces_upload_service_failures() {
		let (base_url, _) =
			recording_server(StatusCode::NOT_FOUND, br#"{"message":"File not found"}"#).await;
		let store = create_upload_service_store(UploadServiceStoreOptions {
			cookie: Some("reloop.session_token=abc"),
			base_url,
			..Default::default()
		});
		assert!(store.get(KEY, None).await.unwrap_err().contains("404"));
	}

	#[tokio::test]
	async fn refuses_without_any_credential() {
		let store = create_upload_service_store(UploadServiceStoreOptions {
			internal_secret: Some("s"),
			base_url: "http://127.0.0.1:1/api/upload".into(),
			..Default::default()
		});
		assert_eq!(
			store.get(KEY, None).await.unwrap_err(),
			"Upload service request is missing the session cookie (or API key)"
		);
	}

	#[tokio::test]
	async fn stops_reading_past_the_cap_even_without_content_length() {
		let pulled = Arc::new(AtomicUsize::new(0));
		let counter = pulled.clone();
		let router = Router::new().route(
			"/api/upload/v1/files/content",
			get(move || {
				let counter = counter.clone();
				async move {
					let chunks = stream::iter(0..10_000).map(move |_| {
						counter.fetch_add(1, Ordering::SeqCst);
						Ok::<_, std::io::Error>(bytes::Bytes::from(vec![0u8; 400]))
					});
					Body::from_stream(chunks).into_response()
				}
			}),
		);
		let mut opts = auth_opts(serve(router).await);
		opts.max_bytes = Some(1000);
		let store = create_upload_service_store(opts);
		let err = store.get(&key(1), None).await.unwrap_err();
		assert!(err.contains("exceeds 1000 bytes"), "{err}");
		// Over TCP the server runs ahead into socket buffers, but nowhere
		// near the 4 MB it would send.
		assert!(pulled.load(Ordering::SeqCst) < 10_000);
	}

	#[tokio::test]
	async fn rejects_on_content_length_before_reading_honours_a_lower_per_read_cap() {
		let router = Router::new().route(
			"/api/upload/v1/files/content",
			get(|| async { "x".repeat(600) }),
		);
		let mut opts = auth_opts(serve(router).await);
		opts.max_bytes = Some(1000);
		let store = create_upload_service_store(opts);
		assert_eq!(store.get(&key(1), None).await.unwrap().len(), 600);
		let err = store.get(&key(1), Some(500)).await.unwrap_err();
		assert_eq!(err, "Attachment exceeds 500 bytes (600)");
	}

	#[tokio::test]
	async fn never_follows_redirects() {
		let router = Router::new().route(
			"/api/upload/v1/files/content",
			get(|| async { (StatusCode::FOUND, [("location", "http://10.0.0.5/")], "") }),
		);
		let store = create_upload_service_store(auth_opts(serve(router).await));
		let err = store.get(&key(1), None).await.unwrap_err();
		assert!(err.starts_with("UnexpectedRedirect fetching"), "{err}");
	}

	#[test]
	fn encodes_like_encode_uri_component() {
		assert_eq!(
			encode_uri_component("uploads/a b?c=d&é!'()*~"),
			"uploads%2Fa%20b%3Fc%3Dd%26%C3%A9!'()*~"
		);
		assert_eq!(
			upload_service_url("https://local.reloop.sh//"),
			"https://local.reloop.sh/api/upload"
		);
	}
}
