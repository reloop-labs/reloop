//! Renderer settings: the TS service's env vars and constants
//! (`templateConfig.constants.htmlToImage`, `html-to-image.ts`).

use std::{path::PathBuf, time::Duration};

use reloop_service::config::{env_opt, env_parse};

/// Largest HTML accepted, in UTF-8 bytes (after trimming).
pub const MAX_HTML_BYTES: usize = 1_000_000;
pub const DEFAULT_WIDTH: f64 = 640.0;
pub const MIN_WIDTH: f64 = 200.0;
pub const MAX_WIDTH: f64 = 2000.0;
pub const DEFAULT_SCALE: f64 = 2.0;
pub const MIN_SCALE: f64 = 1.0;
pub const MAX_SCALE: f64 = 3.0;
pub const DEFAULT_QUALITY: f64 = 80.0;

/// One deadline for a whole render (load, layout, screenshot).
pub const RENDER_TIMEOUT: Duration = Duration::from_millis(15_000);

/// Device-pixel budget per screenshot (~100 MB RGBA). Without it a
/// 2000px-wide page at 3x scale and 8000px tall is ~0.5 GB per render.
pub const MAX_RENDER_PIXELS: f64 = 25_000_000.0;
/// Tallest CSS height captured, whatever the budget allows.
pub const MAX_CSS_HEIGHT: u32 = 8_000;
/// CSS height of the viewport the page is laid out in before it is resized
/// to the content.
pub const INITIAL_VIEWPORT_HEIGHT: u32 = 800;

/// Renders waiting for a slot beyond the running ones; more get 503.
pub const MAX_QUEUED_RENDERS: usize = 16;
/// Upper bound on `HTML_TO_IMAGE_CONCURRENCY`, whatever it is set to: each
/// slot can hold a ~100 MB bitmap plus a renderer process.
const MAX_CONCURRENCY: usize = 16;

/// Thumbnails are always 640 CSS px wide PNGs at the default scale.
pub const THUMBNAIL_WIDTH: f64 = 640.0;
/// Autosave fires every few seconds while typing; render the latest draft
/// once it settles.
pub const DRAFT_THUMBNAIL_DEBOUNCE: Duration = Duration::from_millis(5_000);
/// Pending draft timers kept at once; beyond it new drafts are skipped (a
/// thumbnail is a convenience, memory is not).
pub const MAX_PENDING_DRAFTS: usize = 10_000;
/// Thumbnails are written under the public `templates/` prefix (`upload`'s
/// bucket policy) and never change at the same key until re-rendered.
pub const THUMBNAIL_CACHE_CONTROL: &str = "public, max-age=31536000";

#[derive(Debug, Clone)]
pub struct RenderConfig {
	/// `CHROMIUM_PATH`, else a system Chromium, else whatever chromiumoxide
	/// detects (Chrome on a developer machine).
	pub chromium_path: Option<PathBuf>,
	/// `HTML_TO_IMAGE_CONCURRENCY` (default 2, at least 1).
	pub concurrency: usize,
	/// `CHROMIUM_NO_SANDBOX=1`: skip the sandboxed launch attempt.
	pub no_sandbox: bool,
	/// `CHROMIUM_REQUIRE_SANDBOX=1`: fail rather than fall back to
	/// `--no-sandbox`.
	pub require_sandbox: bool,
	pub timeout: Duration,
}

impl RenderConfig {
	pub fn from_env() -> Self {
		Self {
			chromium_path: resolve_chromium_path(env_opt("CHROMIUM_PATH")),
			concurrency: clamp_concurrency(env_parse::<f64>("HTML_TO_IMAGE_CONCURRENCY", 2.0)),
			no_sandbox: env_opt("CHROMIUM_NO_SANDBOX").as_deref() == Some("1"),
			require_sandbox: env_opt("CHROMIUM_REQUIRE_SANDBOX").as_deref() == Some("1"),
			timeout: RENDER_TIMEOUT,
		}
	}
}

/// `Math.max(1, Number(v) || 2)`, capped.
fn clamp_concurrency(value: f64) -> usize {
	let value = if value.is_finite() && value != 0.0 {
		value
	} else {
		2.0
	};
	(value.max(1.0) as usize).min(MAX_CONCURRENCY)
}

fn resolve_chromium_path(configured: Option<String>) -> Option<PathBuf> {
	if let Some(path) = configured {
		return Some(PathBuf::from(path));
	}
	["/usr/bin/chromium-browser", "/usr/bin/chromium"]
		.into_iter()
		.map(PathBuf::from)
		.find(|p| p.exists())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn concurrency_matches_ts_and_is_capped() {
		assert_eq!(clamp_concurrency(2.0), 2);
		assert_eq!(clamp_concurrency(0.0), 2);
		assert_eq!(clamp_concurrency(f64::NAN), 2);
		assert_eq!(clamp_concurrency(-3.0), 1);
		assert_eq!(clamp_concurrency(4.7), 4);
		assert_eq!(clamp_concurrency(10_000.0), MAX_CONCURRENCY);
	}

	#[test]
	fn configured_path_wins() {
		assert_eq!(
			resolve_chromium_path(Some("/opt/chrome".into())),
			Some(PathBuf::from("/opt/chrome"))
		);
	}
}
