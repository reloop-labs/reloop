//! Headless Chromium over CDP (chromiumoxide): the port of
//! `html-to-image.ts`.
//!
//! Chromium parses attacker-controlled HTML here, so the page gets nothing:
//! no JavaScript, no downloads and no network. Remote images and fonts do not
//! render in thumbnails; inline them as `data:` URLs.
//!
//! Network is cut four ways so one bypass isn't enough:
//!  1. every request the page makes is paused by the CDP `Fetch` domain and
//!     failed unless it is `data:`/`about:blank` (which never reach `Fetch`);
//!  2. DNS resolves nothing (covers dns-prefetch/preconnect, which skip
//!     request interception);
//!  3. all traffic goes to a dead proxy, at launch and again on every
//!     per-render browser context (covers IP literals);
//!  4. JavaScript is off, so WebSocket/WebRTC/service workers can't start.
//!
//! One browser process serves every render; each render gets a fresh
//! browser context (no shared cookies, cache or storage) that is disposed
//! afterwards, also when the render times out or the caller goes away. A
//! crashed or wedged browser is detected and replaced on the next render.

use std::{
	path::PathBuf,
	sync::{
		Arc, Mutex as StdMutex,
		atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
	},
	time::{Duration, Instant},
};

use base64::Engine;
use bytes::Bytes;
use chromiumoxide::{
	Browser, BrowserConfig, Page,
	cdp::{
		browser_protocol::{
			browser::{BrowserContextId, SetDownloadBehaviorBehavior, SetDownloadBehaviorParams},
			emulation::{
				MediaFeature, ScreenOrientation, ScreenOrientationType,
				SetDeviceMetricsOverrideParams, SetEmulatedMediaParams,
				SetScriptExecutionDisabledParams, SetTouchEmulationEnabledParams,
			},
			fetch::{ContinueRequestParams, EventRequestPaused, FailRequestParams},
			network::ErrorReason,
			page::{
				CaptureScreenshotFormat, CaptureScreenshotParams, GetLayoutMetricsParams,
				SetFontFamiliesParams, Viewport,
			},
			target::{CreateBrowserContextParams, CreateTargetParams},
		},
		js_protocol::runtime::EvaluateParams,
	},
	error::CdpError,
};
use futures_util::StreamExt;
use reloop_service::ApiError;
use tokio::{
	sync::{Mutex, Semaphore, SemaphorePermit},
	task::JoinHandle,
};

use super::{
	config::{INITIAL_VIEWPORT_HEIGHT, MAX_QUEUED_RENDERS, RenderConfig},
	errors,
	request::{ImageFormat, RenderRequest, max_render_height, wrap_email_html},
};

/// Where every proxied request goes: the discard port, on which nothing
/// listens. `<-loopback>` stops Chromium bypassing the proxy for loopback.
const DEAD_PROXY: &str = "http://127.0.0.1:9";
const DEAD_PROXY_BYPASS: &str = "<-loopback>";

/// A browser is replaced after this many renders, bounding slow leaks in a
/// long-lived Chromium.
const MAX_RENDERS_PER_BROWSER: u64 = 500;
/// After a failed launch, renders fail fast for this long instead of each
/// paying for another launch attempt.
const LAUNCH_RETRY_AFTER: Duration = Duration::from_secs(5);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Health probe after a failed render; a browser that can't answer
/// `Browser.getVersion` in this time is replaced.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Disposing a context; a browser that can't is replaced.
const DISPOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// URLs remembered per render for logs and tests.
const MAX_RECORDED_BLOCKED: usize = 32;

/// Playwright's `disabledFeatures` (chromiumSwitches.ts), so thumbnails are
/// laid out and painted as the TS service painted them (`PaintHolding` and
/// `RenderDocument` matter for pixels; the rest keep the browser quiet).
const DISABLED_FEATURES: &str = "AvoidUnnecessaryBeforeUnloadCheckSync,BoundaryEventDispatchTracksNodeRemoval,DestroyProfileOnBrowserClose,DialMediaRouteProvider,GlobalMediaControls,HttpsUpgrades,LensOverlay,MediaRouter,PaintHolding,ThirdPartyStoragePartitioning,Translate,AutoDeElevate,RenderDocument,OptimizationHints";

/// Playwright's `platformToFontFamilies` (crPage.ts), sent on every page:
/// the generic families (`serif`, `monospace`, ...) resolve to these rather
/// than to Chromium's own defaults, so thumbnails use the faces the TS
/// service used. Linux is production; macOS is for local runs and tests.
const FONT_FAMILIES_LINUX: &str = r#"{"fontFamilies":{"standard":"Times New Roman","fixed":"Monospace","serif":"Times New Roman","sansSerif":"Arial","cursive":"Comic Sans MS","fantasy":"Impact"}}"#;
const FONT_FAMILIES_MAC: &str = r#"{"fontFamilies":{"standard":"Times","fixed":"Courier","serif":"Times","sansSerif":"Helvetica","cursive":"Apple Chancery","fantasy":"Papyrus"},"forScripts":[{"script":"jpan","fontFamilies":{"standard":"Hiragino Kaku Gothic ProN","fixed":"Osaka-Mono","serif":"Hiragino Mincho ProN","sansSerif":"Hiragino Kaku Gothic ProN"}},{"script":"hang","fontFamilies":{"standard":"Apple SD Gothic Neo","serif":"AppleMyungjo","sansSerif":"Apple SD Gothic Neo"}},{"script":"hans","fontFamilies":{"standard":",PingFang SC,STHeiti","serif":"Songti SC","sansSerif":",PingFang SC,STHeiti","cursive":"Kaiti SC"}},{"script":"hant","fontFamilies":{"standard":",PingFang TC,Heiti TC","serif":"Songti TC","sansSerif":",PingFang TC,Heiti TC","cursive":"Kaiti TC"}}]}"#;

fn font_families() -> SetFontFamiliesParams {
	let json = if cfg!(target_os = "macos") {
		FONT_FAMILIES_MAC
	} else {
		FONT_FAMILIES_LINUX
	};
	serde_json::from_str(json).expect("static font table")
}

/// Every switch Chromium gets, sandbox aside: Playwright's defaults minus the
/// ones that only loosen things for tests (`--disable-popup-blocking`,
/// `--enable-unsafe-swiftshader`, `--allow-pre-commit-input`, ...), then the
/// TS service's own `BASE_ARGS` and `NETWORK_KILL_ARGS`.
pub fn launch_args() -> Vec<String> {
	let mut args: Vec<String> = [
		// Playwright chromiumSwitches
		"--disable-field-trial-config",
		"--disable-background-networking",
		"--disable-background-timer-throttling",
		"--disable-backgrounding-occluded-windows",
		"--disable-back-forward-cache",
		"--disable-breakpad",
		"--disable-client-side-phishing-detection",
		"--disable-component-extensions-with-background-pages",
		"--disable-component-update",
		"--no-default-browser-check",
		"--disable-default-apps",
		"--disable-dev-shm-usage",
		"--disable-extensions",
		"--enable-features=CDPScreenshotNewSurface",
		"--disable-hang-monitor",
		"--disable-ipc-flooding-protection",
		"--disable-prompt-on-repost",
		"--disable-renderer-backgrounding",
		"--force-color-profile=srgb",
		"--metrics-recording-only",
		"--no-first-run",
		"--password-store=basic",
		"--use-mock-keychain",
		"--no-service-autorun",
		"--disable-search-engine-choice-screen",
		"--disable-infobars",
		"--disable-sync",
		// Playwright headless
		"--headless",
		"--hide-scrollbars",
		"--mute-audio",
		"--blink-settings=primaryHoverType=2,availableHoverTypes=2,primaryPointerType=4,availablePointerTypes=4",
		// TS BASE_ARGS
		"--disable-gpu",
		"--font-render-hinting=none",
		// TS NETWORK_KILL_ARGS
		"--host-resolver-rules=MAP * ~NOTFOUND",
		"--proxy-bypass-list=<-loopback>",
		"--disable-domain-reliability",
		"--no-pings",
		"--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
		// CDP over a local port; the page can't reach it (see above).
		"--remote-debugging-port=0",
		"--remote-debugging-address=127.0.0.1",
	]
	.into_iter()
	.map(String::from)
	.collect();
	args.push(format!("--disable-features={DISABLED_FEATURES}"));
	args.push(format!("--proxy-server={DEAD_PROXY}"));
	args
}

/// `isAllowedRenderUrl`: only inline content may load.
pub fn is_allowed_render_url(url: &str) -> bool {
	let lower = url.trim_start().to_ascii_lowercase();
	lower.starts_with("data:") || lower == "about:blank"
}

/// A finished render.
#[derive(Debug, Clone)]
pub struct RenderOutput {
	pub bytes: Bytes,
	/// Requests the page attempted and that were blocked (at most
	/// `MAX_RECORDED_BLOCKED`).
	pub blocked: Vec<String>,
}

/// Shared handle to the renderer. Cheap to clone.
#[derive(Clone)]
pub struct Renderer {
	inner: Arc<Inner>,
}

struct Inner {
	config: RenderConfig,
	slots: Semaphore,
	waiting: AtomicUsize,
	browser: Mutex<BrowserSlot>,
	launches: AtomicU64,
	closed: AtomicBool,
}

#[derive(Default)]
struct BrowserSlot {
	live: Option<Arc<LiveBrowser>>,
	last_failed_launch: Option<(Instant, String)>,
}

struct LiveBrowser {
	browser: Browser,
	handler: JoinHandle<()>,
	dead: Arc<AtomicBool>,
	renders: AtomicU64,
	user_data_dir: PathBuf,
	sandbox: bool,
	pid: Option<u32>,
}

impl LiveBrowser {
	fn usable(&self) -> bool {
		!self.dead.load(Ordering::Acquire)
			&& self.renders.load(Ordering::Relaxed) < MAX_RENDERS_PER_BROWSER
	}
}

impl Drop for LiveBrowser {
	fn drop(&mut self) {
		// `Browser`'s child is kill-on-drop; stop polling its socket and
		// remove its profile once the process is gone.
		self.handler.abort();
		let dir = self.user_data_dir.clone();
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			handle.spawn(async move {
				tokio::time::sleep(Duration::from_secs(1)).await;
				let _ = tokio::fs::remove_dir_all(dir).await;
			});
		}
	}
}

/// Why a render failed: shown to the caller (a fixed sentence) and whether
/// the browser itself may be broken.
enum Failure {
	Timeout,
	Browser(CdpError),
}

impl Renderer {
	pub fn new(config: RenderConfig) -> Self {
		let concurrency = config.concurrency.max(1);
		Self {
			inner: Arc::new(Inner {
				config,
				slots: Semaphore::new(concurrency),
				waiting: AtomicUsize::new(0),
				browser: Mutex::new(BrowserSlot::default()),
				launches: AtomicU64::new(0),
				closed: AtomicBool::new(false),
			}),
		}
	}

	/// `renderHtmlToImage`: the image bytes.
	pub async fn render(&self, request: &RenderRequest) -> Result<Bytes, ApiError> {
		self.render_with_report(request).await.map(|out| out.bytes)
	}

	/// The image plus what the page tried to fetch.
	pub async fn render_with_report(
		&self,
		request: &RenderRequest,
	) -> Result<RenderOutput, ApiError> {
		let _permit = self.acquire_slot().await?;
		// A browser that crashed since the last render is only noticed when
		// it fails; then the render is retried once on a fresh browser.
		let mut attempt = 0;
		loop {
			attempt += 1;
			let live = self.browser().await?;
			live.renders.fetch_add(1, Ordering::Relaxed);
			let started = Instant::now();
			let result =
				tokio::time::timeout(self.inner.config.timeout, render_page(&live, request))
					.await
					.unwrap_or(Err(Failure::Timeout));
			match result {
				Ok(out) => {
					if !out.blocked.is_empty() {
						tracing::info!(
							blocked = out.blocked.len(),
							"HTML-to-image: blocked network requests from rendered HTML"
						);
					}
					tracing::debug!(
						elapsed_ms = started.elapsed().as_millis() as u64,
						"HTML-to-image render done"
					);
					return Ok(out);
				}
				Err(failure) => {
					let retry = attempt == 1 && matches!(failure, Failure::Browser(_));
					let (error, browser_died) = self.fail(&live, failure).await;
					if !(retry && browser_died) {
						return Err(error);
					}
					tracing::warn!("HTML-to-image: retrying the render on a fresh Chromium");
				}
			}
		}
	}

	/// The browser process id, for tests that crash it.
	#[cfg(test)]
	pub(crate) async fn browser_pid(&self) -> Option<u32> {
		self.inner
			.browser
			.lock()
			.await
			.live
			.as_ref()
			.and_then(|live| live.pid)
	}

	#[cfg(test)]
	pub(crate) async fn browser_usable(&self) -> bool {
		self.inner
			.browser
			.lock()
			.await
			.live
			.as_ref()
			.is_some_and(|live| live.usable())
	}

	/// `Browser.getVersion`'s product, e.g. `HeadlessChrome/158.0.8127.108`.
	#[cfg(test)]
	pub(crate) async fn browser_version(&self) -> Option<String> {
		let live = self.inner.browser.lock().await.live.clone()?;
		live.browser.version().await.ok().map(|v| v.product)
	}

	/// Launch Chromium now so the first request is not a cold start. Failure
	/// is logged; the next render retries.
	pub async fn warm(&self) {
		if let Err(error) = self.browser().await {
			tracing::warn!(
				why = error.body.why.as_deref().unwrap_or_default(),
				"HTML-to-image Chromium is not ready; it will retry on first request"
			);
		}
	}

	/// Stop the browser; later renders fail.
	pub async fn close(&self) {
		self.inner.closed.store(true, Ordering::Release);
		let live = self.inner.browser.lock().await.live.take();
		if let Some(live) = live {
			retire(live).await;
		}
	}

	async fn acquire_slot(&self) -> Result<SemaphorePermit<'_>, ApiError> {
		if let Ok(permit) = self.inner.slots.try_acquire() {
			return Ok(permit);
		}
		// Bounded queue: a few renders wait, the rest get 503 right away.
		let queued = self.inner.waiting.fetch_add(1, Ordering::AcqRel);
		let _dequeue = Dequeue(&self.inner.waiting);
		if queued >= MAX_QUEUED_RENDERS {
			return Err(errors::html_to_image_busy());
		}
		self.inner
			.slots
			.acquire()
			.await
			.map_err(|_| errors::html_to_image_failed("The renderer is shutting down."))
	}

	/// The live browser, launching one if there is none or it is broken.
	/// Concurrent callers wait for a single launch.
	async fn browser(&self) -> Result<Arc<LiveBrowser>, ApiError> {
		if self.inner.closed.load(Ordering::Acquire) {
			return Err(errors::html_to_image_failed(
				"The renderer is shutting down.",
			));
		}
		let mut slot = self.inner.browser.lock().await;
		if self.inner.closed.load(Ordering::Acquire) {
			return Err(errors::html_to_image_failed(
				"The renderer is shutting down.",
			));
		}
		if let Some(live) = slot.live.as_ref() {
			if live.usable() {
				return Ok(live.clone());
			}
			let old = slot.live.take().expect("checked above");
			tokio::spawn(retire(old));
		}
		if let Some((at, reason)) = slot.last_failed_launch.as_ref()
			&& at.elapsed() < LAUNCH_RETRY_AFTER
		{
			return Err(errors::html_to_image_failed(reason.clone()));
		}
		match self.launch().await {
			Ok(live) => {
				let live = Arc::new(live);
				slot.live = Some(live.clone());
				slot.last_failed_launch = None;
				Ok(live)
			}
			Err(error) => {
				let reason =
					"Could not launch Chromium. Install Chromium (or set CHROMIUM_PATH) and retry."
						.to_string();
				tracing::error!(error = %error, "HTML-to-image: Chromium launch failed");
				slot.last_failed_launch = Some((Instant::now(), reason.clone()));
				Err(errors::html_to_image_failed(reason))
			}
		}
	}

	/// The sandbox is on by default. Chromium refuses it when running as
	/// root, or when the container's seccomp profile blocks user
	/// namespaces; then retry once without it (unless
	/// CHROMIUM_REQUIRE_SANDBOX=1). CHROMIUM_NO_SANDBOX=1 skips the
	/// sandboxed attempt.
	async fn launch(&self) -> anyhow::Result<LiveBrowser> {
		let config = &self.inner.config;
		if config.no_sandbox {
			return self.launch_once(false).await;
		}
		match self.launch_once(true).await {
			Ok(live) => Ok(live),
			Err(error) if !config.require_sandbox => {
				tracing::warn!(
					error = %error,
					"Chromium sandbox unavailable; falling back to --no-sandbox. Run as a non-root user with user namespaces allowed to keep the sandbox."
				);
				self.launch_once(false).await
			}
			Err(error) => Err(error),
		}
	}

	async fn launch_once(&self, sandbox: bool) -> anyhow::Result<LiveBrowser> {
		let n = self.inner.launches.fetch_add(1, Ordering::Relaxed);
		let user_data_dir =
			std::env::temp_dir().join(format!("reloop-render-{}-{n}", std::process::id()));
		let mut builder = BrowserConfig::builder()
			.disable_default_args()
			.with_head() // `--headless` is in launch_args, as Playwright passes it
			.viewport(None)
			.enable_request_intercept()
			.launch_timeout(LAUNCH_TIMEOUT)
			.request_timeout(self.inner.config.timeout + Duration::from_secs(5))
			.user_data_dir(&user_data_dir);
		// chromiumoxide wants switches without the leading `--`, split at
		// `=` (it would print `----headless` otherwise).
		for switch in launch_args() {
			let switch = switch.trim_start_matches("--");
			builder = match switch.split_once('=') {
				Some((key, value)) => builder.arg((key, value)),
				None => builder.arg(switch),
			};
		}
		if !sandbox {
			builder = builder.no_sandbox();
		}
		if let Some(path) = self.inner.config.chromium_path.as_ref() {
			builder = builder.chrome_executable(path);
		}
		let browser_config = builder.build().map_err(|e| anyhow::anyhow!(e))?;
		tracing::info!(
			executable = %browser_config_executable(&self.inner.config),
			sandbox,
			"Launching Chromium for HTML-to-image"
		);
		let (mut browser, mut handler) = Browser::launch(browser_config).await?;
		let pid = browser.get_mut_child().and_then(|child| child.inner.id());
		let dead = Arc::new(AtomicBool::new(false));
		let flag = dead.clone();
		let handler = tokio::spawn(async move {
			while let Some(event) = handler.next().await {
				if let Err(error) = event
					&& matches!(
						error,
						CdpError::Ws(_) | CdpError::Io(_) | CdpError::ChannelSendError(_)
					) {
					tracing::warn!(error = %error, "HTML-to-image: lost the Chromium connection");
					break;
				}
			}
			flag.store(true, Ordering::Release);
		});
		Ok(LiveBrowser {
			browser,
			handler,
			dead,
			renders: AtomicU64::new(0),
			user_data_dir,
			sandbox,
			pid,
		})
	}

	/// Map a failure to the caller's error, and replace the browser when it
	/// is the browser that failed.
	async fn fail(&self, live: &Arc<LiveBrowser>, failure: Failure) -> (ApiError, bool) {
		let (error, check_browser) = match failure {
			Failure::Timeout => {
				let ms = self.inner.config.timeout.as_millis();
				tracing::warn!(timeout_ms = ms as u64, "HTML-to-image render timed out");
				(
					errors::html_to_image_failed(format!("Render exceeded {ms}ms")),
					true,
				)
			}
			Failure::Browser(error) => {
				tracing::error!(error = %error, "HTML-to-image render failed");
				(
					errors::html_to_image_failed("Chromium could not render the HTML."),
					true,
				)
			}
		};
		let died = check_browser && !probe(live).await;
		if died {
			tracing::warn!(
				sandbox = live.sandbox,
				pid = ?live.pid,
				"HTML-to-image: Chromium is unresponsive; replacing it"
			);
			live.dead.store(true, Ordering::Release);
		}
		(error, died)
	}
}

fn browser_config_executable(config: &RenderConfig) -> String {
	config
		.chromium_path
		.as_ref()
		.map(|p| p.display().to_string())
		.unwrap_or_else(|| "auto-detected".into())
}

struct Dequeue<'a>(&'a AtomicUsize);

impl Drop for Dequeue<'_> {
	fn drop(&mut self) {
		self.0.fetch_sub(1, Ordering::AcqRel);
	}
}

/// Whether the browser still answers.
async fn probe(live: &LiveBrowser) -> bool {
	if live.dead.load(Ordering::Acquire) {
		return false;
	}
	matches!(
		tokio::time::timeout(PROBE_TIMEOUT, live.browser.version()).await,
		Ok(Ok(_))
	)
}

/// Close a browser that is no longer handed out. In-flight renders keep
/// their `Arc`; the process is killed when the last one drops it.
async fn retire(live: Arc<LiveBrowser>) {
	match Arc::try_unwrap(live) {
		Ok(mut live) => {
			let _ = tokio::time::timeout(Duration::from_secs(5), live.browser.close()).await;
			let _ = tokio::time::timeout(Duration::from_secs(5), live.browser.wait()).await;
			if live.browser.try_wait().ok().flatten().is_none() {
				let _ = live.browser.kill().await;
			}
		}
		Err(shared) => {
			shared.dead.store(true, Ordering::Release);
		}
	}
}

/// A browser context for one render, disposed when dropped (on success,
/// failure, timeout or cancellation alike).
struct RenderContext {
	live: Arc<LiveBrowser>,
	id: Option<BrowserContextId>,
	listener: Option<JoinHandle<()>>,
}

impl Drop for RenderContext {
	fn drop(&mut self) {
		if let Some(listener) = self.listener.take() {
			listener.abort();
		}
		let Some(id) = self.id.take() else { return };
		let live = self.live.clone();
		if let Ok(handle) = tokio::runtime::Handle::try_current() {
			handle.spawn(async move {
				let disposed =
					tokio::time::timeout(DISPOSE_TIMEOUT, live.browser.dispose_browser_context(id))
						.await;
				if !matches!(disposed, Ok(Ok(()))) {
					tracing::warn!(
						"HTML-to-image: could not dispose a browser context; replacing Chromium"
					);
					live.dead.store(true, Ordering::Release);
				}
			});
		}
	}
}

async fn render_page(
	live: &Arc<LiveBrowser>,
	request: &RenderRequest,
) -> Result<RenderOutput, Failure> {
	let browser = &live.browser;
	let page_html = wrap_email_html(&request.html, request.width);

	let mut context = RenderContext {
		live: live.clone(),
		id: None,
		listener: None,
	};
	let context_id = browser
		.create_browser_context(
			CreateBrowserContextParams::builder()
				.dispose_on_detach(true)
				.proxy_server(DEAD_PROXY)
				.proxy_bypass_list(DEAD_PROXY_BYPASS)
				.build(),
		)
		.await
		.map_err(Failure::Browser)?;
	context.id = Some(context_id.clone());

	browser
		.execute(SetDownloadBehaviorParams {
			behavior: SetDownloadBehaviorBehavior::Deny,
			browser_context_id: Some(context_id.clone()),
			download_path: None,
			events_enabled: None,
		})
		.await
		.map_err(Failure::Browser)?;

	// Request interception is on for every target from its first moment
	// (`enable_request_intercept`), so nothing loads before this listener.
	let page = browser
		.new_page(
			CreateTargetParams::builder()
				.url("about:blank")
				.browser_context_id(context_id)
				.build()
				.map_err(|e| Failure::Browser(CdpError::msg(e)))?,
		)
		.await
		.map_err(Failure::Browser)?;
	let blocked = Arc::new(StdMutex::new(Vec::new()));
	let mut paused = page
		.event_listener::<EventRequestPaused>()
		.await
		.map_err(Failure::Browser)?;
	let listener_page = page.clone();
	let record = blocked.clone();
	context.listener = Some(tokio::spawn(async move {
		while let Some(event) = paused.next().await {
			let url = &event.request.url;
			if is_allowed_render_url(url) {
				let _ = listener_page
					.execute(ContinueRequestParams::new(event.request_id.clone()))
					.await;
				continue;
			}
			{
				let mut list = record.lock().unwrap_or_else(|e| e.into_inner());
				if list.len() < MAX_RECORDED_BLOCKED {
					list.push(url.chars().take(200).collect());
				}
			}
			let _ = listener_page
				.execute(FailRequestParams::new(
					event.request_id.clone(),
					ErrorReason::BlockedByClient,
				))
				.await;
		}
	}));

	page.execute(font_families())
		.await
		.map_err(Failure::Browser)?;
	page.execute(SetScriptExecutionDisabledParams::new(true))
		.await
		.map_err(Failure::Browser)?;
	set_viewport(&page, request.width, INITIAL_VIEWPORT_HEIGHT, request.scale).await?;
	page.execute(SetTouchEmulationEnabledParams::new(false))
		.await
		.map_err(Failure::Browser)?;
	page.execute(
		SetEmulatedMediaParams::builder()
			.feature(MediaFeature::new("prefers-color-scheme", "light"))
			.build(),
	)
	.await
	.map_err(Failure::Browser)?;

	// document.open/write/close in the utility world, as Playwright's
	// setContent does; page scripts stay off. Waits for `load`.
	page.set_content(&page_html)
		.await
		.map_err(Failure::Browser)?;

	let content_height: f64 = evaluate(
		&page,
		"Math.max(document.documentElement.scrollHeight, document.documentElement.offsetHeight, 1)",
		false,
	)
	.await?
	.and_then(|v| v.as_f64())
	.unwrap_or(1.0);
	let height = (content_height.ceil().max(1.0) as u32)
		.min(max_render_height(request.width, request.scale));
	set_viewport(&page, request.width, height, request.scale).await?;

	// Playwright waits for web fonts before every screenshot.
	let _ = evaluate(&page, "document.fonts.ready.then(() => true)", true).await;

	// Viewport-only (not full page) so the pixel budget above holds.
	let metrics = page
		.execute(GetLayoutMetricsParams::default())
		.await
		.map_err(Failure::Browser)?;
	let visual = &metrics.result.css_visual_viewport;
	let mut capture = CaptureScreenshotParams::builder()
		.format(match request.format {
			ImageFormat::Png => CaptureScreenshotFormat::Png,
			ImageFormat::Jpeg => CaptureScreenshotFormat::Jpeg,
			ImageFormat::Webp => CaptureScreenshotFormat::Webp,
		})
		.clip(Viewport {
			x: visual.page_x,
			y: visual.page_y,
			width: f64::from(request.width) / visual.scale,
			height: f64::from(height) / visual.scale,
			scale: visual.scale,
		})
		.capture_beyond_viewport(false)
		.build();
	if request.format != ImageFormat::Png {
		capture.quality = Some(i64::from(request.quality));
	}
	let shot = page.execute(capture).await.map_err(Failure::Browser)?;
	let data: &str = shot.result.data.as_ref();
	let bytes = base64::engine::general_purpose::STANDARD
		.decode(data)
		.map_err(|e| Failure::Browser(CdpError::msg(format!("screenshot decode: {e}"))))?;

	let blocked = blocked.lock().unwrap_or_else(|e| e.into_inner()).clone();
	drop(context);
	Ok(RenderOutput {
		bytes: Bytes::from(bytes),
		blocked,
	})
}

/// `page.setViewportSize` with the context's device scale factor, as
/// Playwright sends it (screen = viewport, not mobile).
async fn set_viewport(page: &Page, width: u32, height: u32, scale: f64) -> Result<(), Failure> {
	let mut params = SetDeviceMetricsOverrideParams::new(width, height, scale, false);
	params.screen_width = Some(i64::from(width));
	params.screen_height = Some(i64::from(height));
	params.screen_orientation = Some(ScreenOrientation::new(
		ScreenOrientationType::LandscapePrimary,
		0,
	));
	page.execute(params)
		.await
		.map(|_| ())
		.map_err(Failure::Browser)
}

/// Evaluate in chromiumoxide's isolated world (page scripts are disabled;
/// this is the automation's own context, like Playwright's utility world).
async fn evaluate(
	page: &Page,
	expression: &str,
	await_promise: bool,
) -> Result<Option<serde_json::Value>, Failure> {
	let context_id = page
		.secondary_execution_context()
		.await
		.map_err(Failure::Browser)?;
	let mut params = EvaluateParams::builder()
		.expression(expression)
		.return_by_value(true)
		.await_promise(await_promise)
		.build()
		.map_err(|e| Failure::Browser(CdpError::msg(e)))?;
	params.context_id = context_id;
	let result = page
		.evaluate_expression(params)
		.await
		.map_err(Failure::Browser)?;
	Ok(result.value().cloned())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_inline_urls_are_allowed() {
		assert!(is_allowed_render_url("data:image/png;base64,AAAA"));
		assert!(is_allowed_render_url("about:blank"));
		for url in [
			"https://1.1.1.1/logo.png",
			"https://cdn.example.com/logo.png",
			"http://169.254.169.254/latest/meta-data/",
			"http://10.0.0.5:8222/varz",
			"http://127.0.0.1:8000/metrics",
			"http://[::1]/",
			"ws://10.0.0.1/",
			"file:///etc/passwd",
			"blob:https://evil.example/uuid",
			"ftp://1.1.1.1/x",
			"about:srcdoc",
			"chrome://settings",
		] {
			assert!(!is_allowed_render_url(url), "{url}");
		}
	}

	#[test]
	fn font_tables_parse() {
		assert_eq!(
			font_families().font_families.fixed.as_deref(),
			Some(if cfg!(target_os = "macos") {
				"Courier"
			} else {
				"Monospace"
			})
		);
		let linux: SetFontFamiliesParams = serde_json::from_str(FONT_FAMILIES_LINUX).unwrap();
		let mac: SetFontFamiliesParams = serde_json::from_str(FONT_FAMILIES_MAC).unwrap();
		assert_eq!(linux.font_families.sans_serif.as_deref(), Some("Arial"));
		assert_eq!(mac.for_scripts.map(|s| s.len()), Some(4));
	}

	#[test]
	fn launch_hardening() {
		let args = launch_args();
		assert!(!args.iter().any(|a| a == "--no-sandbox"));
		assert!(
			args.iter()
				.any(|a| a == "--host-resolver-rules=MAP * ~NOTFOUND")
		);
		assert!(
			args.iter()
				.any(|a| a == "--proxy-server=http://127.0.0.1:9")
		);
		assert!(args.iter().any(|a| a == "--proxy-bypass-list=<-loopback>"));
		assert!(args.iter().any(|a| a == "--force-color-profile=srgb"));
		for loosening in [
			"--disable-popup-blocking",
			"--enable-unsafe-swiftshader",
			"--disable-web-security",
		] {
			assert!(!args.iter().any(|a| a == loosening), "{loosening}");
		}
		assert_eq!(
			args.iter()
				.filter(|a| a.starts_with("--disable-features="))
				.count(),
			1
		);
	}
}
