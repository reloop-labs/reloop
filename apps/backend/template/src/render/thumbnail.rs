//! Template thumbnails: `template-thumbnail.ts` and `s3.ts`.
//!
//! A thumbnail is the 640px PNG of a template's HTML, stored at
//! `templates/<org>/<templateId>/thumbnail.png` (public prefix) and linked
//! from `template.thumbnail_url`. Renders for one template are shared while
//! one is running, and autosaved drafts are debounced per template.

use std::{
	collections::HashMap,
	sync::{Arc, Mutex as StdMutex},
};

use bytes::Bytes;
use futures_util::{
	FutureExt,
	future::{BoxFuture, Shared},
};
use reloop_service::{
	ApiError,
	s3::{S3Config, S3Storage},
};
use sqlx::PgPool;
use tokio::task::JoinHandle;

use super::{
	browser::Renderer,
	config::{
		DRAFT_THUMBNAIL_DEBOUNCE, MAX_HTML_BYTES, MAX_PENDING_DRAFTS, THUMBNAIL_CACHE_CONTROL,
	},
	db, errors,
	request::thumbnail_request,
};

/// Bytes of draft HTML held by pending debounce timers, all templates
/// together. Beyond it new drafts are skipped until timers fire.
const MAX_PENDING_DRAFT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ThumbnailResult {
	/// Empty when `url` points at an already stored thumbnail.
	pub bytes: Bytes,
	pub url: Option<String>,
}

/// `templates/<org>/<templateId>/thumbnail.png`, as the TS service writes it.
pub fn thumbnail_key(organization_id: &str, template_id: &str) -> String {
	format!("templates/{organization_id}/{template_id}/thumbnail.png")
}

/// `publicObjectUrl`: `${S3_PUBLIC_URL}/${key}` when set, otherwise
/// `${S3_ENDPOINT}/${bucket}/${key}` (https when the URL has no scheme).
pub fn public_object_url(config: &S3Config, key: &str) -> String {
	config.public_object_url(key)
}

type Job = Shared<BoxFuture<'static, Result<ThumbnailResult, ApiError>>>;
type Runner = Arc<
	dyn Fn(Target, String) -> BoxFuture<'static, Result<ThumbnailResult, ApiError>> + Send + Sync,
>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
	pub template_id: String,
	pub organization_id: String,
}

#[derive(Clone)]
pub struct Thumbnails {
	inner: Arc<Inner>,
}

struct Inner {
	db: PgPool,
	run: Runner,
	inflight: StdMutex<HashMap<Target, Job>>,
	drafts: StdMutex<Drafts>,
}

#[derive(Default)]
struct Drafts {
	pending: HashMap<Target, PendingDraft>,
	bytes: usize,
	next_id: u64,
	closed: bool,
}

struct PendingDraft {
	id: u64,
	bytes: usize,
	timer: JoinHandle<()>,
}

impl Thumbnails {
	pub fn new(renderer: Renderer, s3: S3Config, db: PgPool) -> Self {
		let storage = S3Storage::new(&s3);
		let persist_db = db.clone();
		let run: Runner = Arc::new(move |target: Target, html: String| {
			let renderer = renderer.clone();
			let storage = storage.clone();
			let s3 = s3.clone();
			let db = persist_db.clone();
			async move { render_and_store(&renderer, &storage, &s3, &db, &target, &html).await }
				.boxed()
		});
		Self::with_runner(db, run)
	}

	fn with_runner(db: PgPool, run: Runner) -> Self {
		Self {
			inner: Arc::new(Inner {
				db,
				run,
				inflight: StdMutex::new(HashMap::new()),
				drafts: StdMutex::new(Drafts::default()),
			}),
		}
	}

	/// `refreshTemplateThumbnail`: render and store now, sharing a render
	/// already running for this template. The render runs to the end even
	/// when every caller has gone away.
	pub async fn refresh(&self, target: Target, html: String) -> Result<ThumbnailResult, ApiError> {
		let job = {
			let mut inflight = self
				.inner
				.inflight
				.lock()
				.unwrap_or_else(|e| e.into_inner());
			if let Some(job) = inflight.get(&target) {
				job.clone()
			} else {
				let inner = self.inner.clone();
				let key = target.clone();
				// Spawned while the map is locked, so the task's removal
				// below always finds this entry, never a later one.
				let task = tokio::spawn(async move {
					let result = (inner.run)(key.clone(), html).await;
					inner
						.inflight
						.lock()
						.unwrap_or_else(|e| e.into_inner())
						.remove(&key);
					result
				});
				let job: Job = async move {
					task.await.unwrap_or_else(|_| {
						Err(errors::html_to_image_failed(
							"The thumbnail render was interrupted.",
						))
					})
				}
				.boxed()
				.shared();
				inflight.insert(target, job.clone());
				job
			}
		};
		job.await
	}

	/// The create-version path: refresh in the background, log failures.
	pub fn refresh_in_background(&self, target: Target, html: String) {
		let this = self.clone();
		tokio::spawn(async move {
			let template_id = target.template_id.clone();
			if let Err(error) = this.refresh(target, html).await {
				tracing::warn!(
					template_id,
					why = error.body.why.as_deref().unwrap_or_default(),
					"Background template thumbnail refresh failed"
				);
			}
		});
	}

	/// `scheduleDraftThumbnail`: autosave fires every few seconds while
	/// typing, so renders are debounced per template and only the latest
	/// HTML is captured.
	pub fn schedule_draft(&self, target: Target, html: String) {
		let html_bytes = html.len();
		// Would fail validation when the timer fires; don't hold it.
		if html.trim().is_empty() || html_bytes > MAX_HTML_BYTES * 2 {
			return;
		}
		let mut drafts = self.inner.drafts.lock().unwrap_or_else(|e| e.into_inner());
		if drafts.closed {
			return;
		}
		let previous_bytes = drafts.pending.get(&target).map(|p| p.bytes);
		if previous_bytes.is_none() && drafts.pending.len() >= MAX_PENDING_DRAFTS {
			tracing::warn!("Too many pending draft thumbnails; skipping this one");
			return;
		}
		if drafts.bytes - previous_bytes.unwrap_or(0) + html_bytes > MAX_PENDING_DRAFT_BYTES {
			// Keeps the earlier draft's timer, if any.
			tracing::warn!("Pending draft thumbnails hold too much HTML; skipping this one");
			return;
		}
		if let Some(previous) = drafts.pending.remove(&target) {
			previous.timer.abort();
			drafts.bytes -= previous.bytes;
		}
		drafts.next_id += 1;
		let id = drafts.next_id;
		let this = self.clone();
		let key = target.clone();
		let timer = tokio::spawn(async move {
			tokio::time::sleep(DRAFT_THUMBNAIL_DEBOUNCE).await;
			{
				let mut drafts = this.inner.drafts.lock().unwrap_or_else(|e| e.into_inner());
				match drafts.pending.get(&key) {
					Some(pending) if pending.id == id => {
						let bytes = pending.bytes;
						drafts.pending.remove(&key);
						drafts.bytes -= bytes;
					}
					// Superseded (its abort raced with the wake-up) or closed.
					_ => return,
				}
			}
			let template_id = key.template_id.clone();
			if let Err(error) = this.refresh(key, html).await {
				tracing::warn!(
					template_id,
					why = error.body.why.as_deref().unwrap_or_default(),
					"Draft template thumbnail refresh failed"
				);
			}
		});
		drafts.pending.insert(
			target,
			PendingDraft {
				id,
				bytes: html_bytes,
				timer,
			},
		);
		drafts.bytes += html_bytes;
	}

	/// `resolveTemplateThumbnail`: the stored URL, else a fresh render of
	/// the latest version's HTML.
	pub async fn resolve(&self, target: Target) -> Result<ThumbnailResult, ApiError> {
		let stored =
			db::find_thumbnail_url(&self.inner.db, &target.template_id, &target.organization_id)
				.await
				.map_err(ApiError::internal)?;
		let Some(stored) = stored else {
			return Err(errors::not_found(&target.template_id));
		};
		if let Some(url) = stored.filter(|u| !u.is_empty()) {
			return Ok(ThumbnailResult {
				bytes: Bytes::new(),
				url: Some(url),
			});
		}
		let html = db::latest_rendered_html(&self.inner.db, &target.template_id)
			.await
			.map_err(ApiError::internal)?
			.filter(|h| !h.trim().is_empty());
		let Some(html) = html else {
			return Err(errors::thumbnail_not_found(&target.template_id));
		};
		self.refresh(target, html).await
	}

	/// Drop pending draft timers (as the TS process did on exit).
	pub fn close(&self) {
		let mut drafts = self.inner.drafts.lock().unwrap_or_else(|e| e.into_inner());
		drafts.closed = true;
		for (_, pending) in drafts.pending.drain() {
			pending.timer.abort();
		}
		drafts.bytes = 0;
	}

	#[cfg(test)]
	fn pending_drafts(&self) -> (usize, usize) {
		let drafts = self.inner.drafts.lock().unwrap();
		(drafts.pending.len(), drafts.bytes)
	}
}

/// `renderAndStoreThumbnail`. A failed upload or DB write is logged and the
/// rendered bytes are still returned.
async fn render_and_store(
	renderer: &Renderer,
	storage: &S3Storage,
	s3: &S3Config,
	db: &PgPool,
	target: &Target,
	html: &str,
) -> Result<ThumbnailResult, ApiError> {
	let request = thumbnail_request(html)?;
	let bytes = renderer.render(&request).await?;

	let key = thumbnail_key(&target.organization_id, &target.template_id);
	let mut url = None;
	let stored = async {
		storage
			.put_with_cache_control(&key, bytes.clone(), "image/png", THUMBNAIL_CACHE_CONTROL)
			.await?;
		let public = public_object_url(s3, &key);
		url = Some(public.clone());
		db::set_thumbnail_url(db, &target.template_id, &target.organization_id, &public).await?;
		anyhow::Ok(())
	}
	.await;
	if let Err(error) = stored {
		tracing::warn!(
			template_id = target.template_id,
			error = %error,
			"Rendered template thumbnail but failed to persist it"
		);
	}
	Ok(ThumbnailResult { bytes, url })
}

#[cfg(test)]
mod tests {
	use std::{
		sync::atomic::{AtomicUsize, Ordering},
		time::Duration,
	};

	use super::*;

	fn target(id: &str) -> Target {
		Target {
			template_id: id.into(),
			organization_id: "org_1".into(),
		}
	}

	fn lazy_db() -> PgPool {
		sqlx::postgres::PgPoolOptions::new()
			.connect_lazy("postgres://unused@127.0.0.1:1/unused")
			.unwrap()
	}

	/// A runner that counts calls, remembers the HTML and takes `delay`.
	fn counting(delay: Duration) -> (Thumbnails, Arc<AtomicUsize>, Arc<StdMutex<Vec<String>>>) {
		let calls = Arc::new(AtomicUsize::new(0));
		let seen = Arc::new(StdMutex::new(Vec::new()));
		let (c, s) = (calls.clone(), seen.clone());
		let run: Runner = Arc::new(move |_target, html: String| {
			let (c, s) = (c.clone(), s.clone());
			async move {
				c.fetch_add(1, Ordering::SeqCst);
				s.lock().unwrap().push(html.clone());
				tokio::time::sleep(delay).await;
				Ok(ThumbnailResult {
					bytes: Bytes::from(html),
					url: None,
				})
			}
			.boxed()
		});
		(Thumbnails::with_runner(lazy_db(), run), calls, seen)
	}

	#[test]
	fn keys_and_urls_match_ts() {
		assert_eq!(
			thumbnail_key("org_1", "tpl_2"),
			"templates/org_1/tpl_2/thumbnail.png"
		);
		let mut s3 = S3Config {
			endpoint: "http://localhost:9010/".into(),
			access_key: String::new(),
			secret_key: String::new(),
			bucket: "reloop-uploads".into(),
			region: "us-east-1".into(),
			force_path_style: true,
			public_url: None,
		};
		assert_eq!(
			public_object_url(&s3, "templates/o/t/thumbnail.png"),
			"http://localhost:9010/reloop-uploads/templates/o/t/thumbnail.png"
		);
		s3.endpoint = "s3.reloop.sh".into();
		assert_eq!(
			public_object_url(&s3, "k"),
			"https://s3.reloop.sh/reloop-uploads/k"
		);
		s3.public_url = Some("https://files.example.com/".into());
		assert_eq!(
			public_object_url(&s3, "templates/o/t/thumbnail.png"),
			"https://files.example.com/templates/o/t/thumbnail.png"
		);
	}

	#[tokio::test]
	async fn concurrent_refreshes_share_one_render() {
		let (thumbs, calls, _) = counting(Duration::from_millis(100));
		let a = thumbs.refresh(target("t1"), "<p>a</p>".into());
		let b = thumbs.refresh(target("t1"), "<p>b</p>".into());
		let c = thumbs.refresh(target("t2"), "<p>c</p>".into());
		let (a, b, c) = tokio::join!(a, b, c);
		assert_eq!(calls.load(Ordering::SeqCst), 2);
		// The second caller gets the first render, as in TS.
		assert_eq!(a.unwrap().bytes, b.unwrap().bytes);
		assert_eq!(c.unwrap().bytes, Bytes::from("<p>c</p>"));
		// Finished jobs leave the map, so the next refresh renders again.
		thumbs
			.refresh(target("t1"), "<p>d</p>".into())
			.await
			.unwrap();
		assert_eq!(calls.load(Ordering::SeqCst), 3);
	}

	#[tokio::test]
	async fn abandoned_refresh_still_completes_and_clears() {
		let (thumbs, calls, _) = counting(Duration::from_millis(50));
		let fut = thumbs.refresh(target("t1"), "<p>a</p>".into());
		// Poll once, then drop: the caller went away.
		let _ = tokio::time::timeout(Duration::from_millis(5), fut).await;
		tokio::time::sleep(Duration::from_millis(100)).await;
		assert_eq!(calls.load(Ordering::SeqCst), 1);
		assert!(thumbs.inner.inflight.lock().unwrap().is_empty());
	}

	#[tokio::test(start_paused = true)]
	async fn drafts_are_debounced_to_the_latest_html() {
		let (thumbs, calls, seen) = counting(Duration::from_millis(1));
		for i in 0..5 {
			thumbs.schedule_draft(target("t1"), format!("<p>{i}</p>"));
			tokio::time::sleep(Duration::from_secs(1)).await;
		}
		thumbs.schedule_draft(target("t2"), "<p>other</p>".into());
		assert_eq!(calls.load(Ordering::SeqCst), 0);
		tokio::time::sleep(DRAFT_THUMBNAIL_DEBOUNCE + Duration::from_secs(1)).await;
		assert_eq!(calls.load(Ordering::SeqCst), 2);
		let mut seen = seen.lock().unwrap().clone();
		seen.sort();
		assert_eq!(
			seen,
			vec!["<p>4</p>".to_string(), "<p>other</p>".to_string()]
		);
		assert_eq!(thumbs.pending_drafts(), (0, 0));
	}

	#[tokio::test(start_paused = true)]
	async fn drafts_are_bounded_and_dropped_on_close() {
		let (thumbs, calls, _) = counting(Duration::from_millis(1));
		thumbs.schedule_draft(target("empty"), "   ".into());
		thumbs.schedule_draft(target("huge"), "x".repeat(MAX_HTML_BYTES * 2 + 1));
		assert_eq!(thumbs.pending_drafts(), (0, 0));
		let big = "x".repeat(MAX_HTML_BYTES);
		for i in 0..70 {
			thumbs.schedule_draft(target(&format!("t{i}")), big.clone());
		}
		let (count, bytes) = thumbs.pending_drafts();
		assert!(bytes <= MAX_PENDING_DRAFT_BYTES);
		assert_eq!(count, MAX_PENDING_DRAFT_BYTES / MAX_HTML_BYTES);
		thumbs.close();
		assert_eq!(thumbs.pending_drafts(), (0, 0));
		thumbs.schedule_draft(target("late"), "<p>x</p>".into());
		tokio::time::sleep(DRAFT_THUMBNAIL_DEBOUNCE * 2).await;
		assert_eq!(calls.load(Ordering::SeqCst), 0);
	}
}
