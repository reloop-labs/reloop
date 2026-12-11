//! Renderer tests against a real Chromium: pixel parity with the TS
//! service's thumbnails, network isolation, budgets, timeouts, concurrency
//! and crash recovery.
//!
//! They need Chromium: `CHROMIUM_PATH`, a system `chromium`, or Chrome where
//! chromiumoxide finds it. Without one they are skipped, unless
//! `RENDER_E2E=1`, which makes a missing browser a failure (CI).

use std::{
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
	time::Duration,
};

use futures_util::future::join_all;
use serde::Deserialize;
use tokio::{io::AsyncReadExt, net::TcpListener};

use super::{
	browser::{RenderOutput, Renderer},
	config::{RENDER_TIMEOUT, RenderConfig},
	request::{RenderInput, RenderRequest, parse_render_request},
};

const MAC_CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

fn chromium_path() -> Option<PathBuf> {
	let configured = RenderConfig::from_env().chromium_path;
	configured.or_else(|| {
		Path::new(MAC_CHROME)
			.exists()
			.then(|| PathBuf::from(MAC_CHROME))
	})
}

fn config(concurrency: usize, timeout: Duration) -> RenderConfig {
	RenderConfig {
		chromium_path: chromium_path(),
		concurrency,
		no_sandbox: std::env::var("CHROMIUM_NO_SANDBOX").as_deref() == Ok("1"),
		require_sandbox: false,
		timeout,
	}
}

/// A renderer whose browser is up, or `None` (test skipped) without one.
async fn renderer_with(config: RenderConfig) -> Option<Renderer> {
	let renderer = Renderer::new(config);
	match renderer.render(&request("<p>warm</p>", 200, 1.0)).await {
		Ok(_) => Some(renderer),
		Err(error) if std::env::var("RENDER_E2E").as_deref() != Ok("1") => {
			eprintln!(
				"skipping: Chromium unavailable ({})",
				error.body.why.as_deref().unwrap_or_default()
			);
			None
		}
		Err(error) => panic!("RENDER_E2E=1 but Chromium is unavailable: {error:?}"),
	}
}

async fn renderer() -> Option<Renderer> {
	renderer_with(config(2, RENDER_TIMEOUT)).await
}

fn request(html: &str, width: u32, scale: f64) -> RenderRequest {
	parse_render_request(RenderInput {
		html: Some(html),
		width: Some(f64::from(width)),
		scale: Some(scale),
		..RenderInput::default()
	})
	.unwrap()
}

struct Image {
	width: u32,
	height: u32,
	/// RGBA8.
	pixels: Vec<u8>,
}

impl Image {
	fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
		let i = ((y * self.width + x) * 4) as usize;
		self.pixels[i..i + 4].try_into().unwrap()
	}
}

fn decode_png(bytes: &[u8]) -> Image {
	let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
	decoder.set_transformations(
		png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
	);
	let mut reader = decoder.read_info().unwrap();
	let mut buf = vec![0; reader.output_buffer_size().unwrap()];
	let info = reader.next_frame(&mut buf).unwrap();
	buf.truncate(info.buffer_size());
	let pixels = match info.color_type {
		png::ColorType::Rgba => buf,
		png::ColorType::GrayscaleAlpha => buf
			.chunks(2)
			.flat_map(|p| [p[0], p[0], p[0], p[1]])
			.collect(),
		other => panic!("unexpected PNG color type {other:?}"),
	};
	Image {
		width: info.width,
		height: info.height,
		pixels,
	}
}

/// Share of pixels where any channel differs by more than `tolerance`.
fn diff_ratio(a: &Image, b: &Image, tolerance: u8) -> f64 {
	assert_eq!(
		(a.width, a.height),
		(b.width, b.height),
		"image sizes differ"
	);
	let differing = a
		.pixels
		.chunks(4)
		.zip(b.pixels.chunks(4))
		.filter(|(p, q)| {
			p.iter()
				.zip(q.iter())
				.any(|(x, y)| x.abs_diff(*y) > tolerance)
		})
		.count();
	differing as f64 / f64::from(a.width * a.height)
}

fn fixtures() -> PathBuf {
	Path::new(env!("CARGO_MANIFEST_DIR")).join("src/render/fixtures")
}

#[derive(Deserialize)]
struct Manifest {
	cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
	name: String,
	width: u32,
	scale: f64,
	/// Set when the TS reference itself is wrong; only its size is compared.
	#[serde(default, rename = "tsDefect")]
	ts_defect: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reference {
	browser_version: String,
	platform: String,
}

fn node_platform() -> &'static str {
	match std::env::consts::OS {
		"macos" => "darwin",
		"windows" => "win32",
		other => other,
	}
}

/// Every fixture rendered here matches the TS service's render of it
/// (`fixtures/*.ts.png`, captured from the retired TS service). Fonts and
/// rasterization differ between Chromium builds and platforms, so the
/// comparison runs only on the browser and platform the references were
/// drawn with; elsewhere only sizes are compared.
#[tokio::test]
async fn thumbnails_match_the_typescript_renderer() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let dir = fixtures();
	let manifest: Manifest =
		serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
	let reference: Reference =
		serde_json::from_slice(&std::fs::read(dir.join("reference.json")).unwrap()).unwrap();
	let version = renderer.browser_version().await.unwrap_or_default();
	let same_browser =
		version.ends_with(&reference.browser_version) && reference.platform == node_platform();
	if !same_browser {
		eprintln!(
			"pixel comparison skipped: references are from {} on {}, this is {version} on {}",
			reference.browser_version,
			reference.platform,
			node_platform()
		);
	}

	assert!(manifest.cases.len() >= 8);
	for case in manifest.cases {
		let html = std::fs::read_to_string(dir.join(format!("{}.html", case.name))).unwrap();
		let expected =
			decode_png(&std::fs::read(dir.join(format!("{}.ts.png", case.name))).unwrap());
		let bytes = renderer
			.render(&request(&html, case.width, case.scale))
			.await
			.unwrap();
		// RENDER_DUMP_DIR=/tmp/x keeps the Rust renders for a side-by-side look.
		if let Ok(dump) = std::env::var("RENDER_DUMP_DIR") {
			std::fs::write(
				Path::new(&dump).join(format!("{}.rs.png", case.name)),
				&bytes,
			)
			.unwrap();
		}
		let actual = decode_png(&bytes);
		assert_eq!(
			(actual.width, actual.height),
			(expected.width, expected.height),
			"{}: size differs from the TS render",
			case.name
		);
		if let Some(defect) = case.ts_defect.as_deref() {
			eprintln!("{}: pixels not compared: {defect}", case.name);
		} else if same_browser {
			let ratio = diff_ratio(&actual, &expected, 8);
			eprintln!("{}: {:.4}% of pixels differ", case.name, ratio * 100.0);
			assert!(
				ratio <= 0.001,
				"{}: {:.3}% of pixels differ",
				case.name,
				ratio * 100.0
			);
		}
	}
}

/// A local server that counts every connection it gets.
async fn counting_server() -> (String, Arc<AtomicUsize>) {
	let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
	let origin = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
	let hits = Arc::new(AtomicUsize::new(0));
	let counter = hits.clone();
	tokio::spawn(async move {
		while let Ok((mut socket, _)) = listener.accept().await {
			counter.fetch_add(1, Ordering::SeqCst);
			let mut buf = [0u8; 1024];
			let _ = socket.read(&mut buf).await;
		}
	});
	(origin, hits)
}

async fn render_report(renderer: &Renderer, html: &str) -> RenderOutput {
	renderer
		.render_with_report(&request(html, 600, 1.0))
		.await
		.unwrap()
}

/// SSRF: whatever the HTML asks for, nothing leaves the browser. The cloud
/// metadata address is refused before any connection (it shows up as
/// blocked), and a local server sees no connection at all.
#[tokio::test]
async fn templates_make_no_network_requests() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let (origin, hits) = counting_server().await;
	let html = format!(
		r#"<!DOCTYPE html><html><head>
<meta http-equiv="refresh" content="0; url=http://{origin}/refresh">
<link rel="stylesheet" href="http://{origin}/style.css">
<link rel="dns-prefetch" href="//internal.example">
<link rel="preconnect" href="http://{origin}">
<link rel="prefetch" href="http://{origin}/prefetch">
<link rel="icon" href="http://{origin}/favicon.ico">
<style>
@import url("http://{origin}/import.css");
@font-face {{ font-family: x; src: url("http://{origin}/font.woff2"); }}
body {{ font-family: x; background: url("http://{origin}/bg.png"); }}
</style>
<script src="http://{origin}/script.js"></script>
</head><body>
<img src="http://169.254.169.254/latest/meta-data/iam/security-credentials/">
<img src="http://{origin}/img.png" srcset="http://{origin}/img2.png 2x">
<img src="https://{origin}/tls.png">
<img src="http://[::1]:{port}/v6.png">
<img src="file:///etc/passwd">
<iframe src="http://{origin}/frame"></iframe>
<iframe src="data:text/html,<img src='http://{origin}/nested.png'><link rel=stylesheet href='http://{origin}/nested.css'>"></iframe>
<iframe srcdoc="<img src='http://{origin}/srcdoc.png'>"></iframe>
<object data="http://{origin}/object"></object>
<embed src="http://{origin}/embed">
<video poster="http://{origin}/poster.png" src="http://{origin}/video.mp4"></video>
<audio src="http://{origin}/audio.mp3" autoplay></audio>
<input type="image" src="http://{origin}/input.png">
<table background="http://{origin}/table.png"><tr><td>x</td></tr></table>
<svg><image href="http://{origin}/svg.png" width="10" height="10"/></svg>
<form action="http://{origin}/form" method="post"><input name="a" value="b" autofocus></form>
<a href="http://{origin}/link" ping="http://{origin}/ping">link</a>
<script>fetch("http://{origin}/fetch"); new WebSocket("ws://{origin}/ws"); navigator.sendBeacon("http://{origin}/beacon"); location = "http://{origin}/nav";</script>
<p>Hello</p>
</body></html>"#,
		port = origin.rsplit(':').next().unwrap(),
	);

	let out = render_report(&renderer, &html).await;
	assert!(out.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
	// Give any stray request time to arrive.
	tokio::time::sleep(Duration::from_millis(500)).await;
	assert_eq!(
		hits.load(Ordering::SeqCst),
		0,
		"the page reached the network"
	);
	assert!(
		out.blocked
			.iter()
			.any(|u| u.starts_with("http://169.254.169.254/")),
		"metadata request was not intercepted: {:?}",
		out.blocked
	);
	assert!(out.blocked.iter().all(|u| !u.starts_with("data:")));
}

/// Page scripts don't run: the script would paint the page red.
#[tokio::test]
async fn javascript_is_disabled() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let html = r#"<!DOCTYPE html><html><body style="margin:0;background:#fff">
<div id="x" style="width:100px;height:100px"></div>
<script>document.body.style.background = "rgb(255, 0, 0)";</script>
<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" onerror="document.body.style.background='rgb(255,0,0)'">
</body></html>"#;
	let image = decode_png(&renderer.render(&request(html, 300, 1.0)).await.unwrap());
	assert_eq!(image.pixel(10, 10), [255, 255, 255, 255]);
}

#[tokio::test]
async fn screenshots_respect_the_pixel_budget() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let tall = r#"<div style="height:20000px;background:#123456"></div>"#;

	let image = decode_png(&renderer.render(&request(tall, 640, 2.0)).await.unwrap());
	// Capped at 8,000 CSS px.
	assert_eq!((image.width, image.height), (1280, 16_000));

	let image = decode_png(&renderer.render(&request(tall, 2000, 3.0)).await.unwrap());
	// 25 M device pixels: 1388 CSS px at 2000 × 3x.
	assert_eq!((image.width, image.height), (6000, 4164));
	assert!(u64::from(image.width) * u64::from(image.height) <= 25_000_000);

	// Short content keeps the 800px layout viewport (`scrollHeight`), as in
	// the TS service.
	let short = r#"<div style="height:50px;background:#000"></div>"#;
	let image = decode_png(&renderer.render(&request(short, 300, 1.0)).await.unwrap());
	assert_eq!((image.width, image.height), (300, 800));
}

#[tokio::test]
async fn jpeg_and_webp_are_encoded() {
	let Some(renderer) = renderer().await else {
		return;
	};
	for (format, magic) in [("jpeg", &b"\xff\xd8\xff"[..]), ("webp", &b"RIFF"[..])] {
		let request = parse_render_request(RenderInput {
			html: Some("<p>x</p>"),
			format: Some(format),
			quality: Some(50.0),
			..RenderInput::default()
		})
		.unwrap();
		let bytes = renderer.render(&request).await.unwrap();
		assert!(bytes.starts_with(magic), "{format}");
	}
}

#[tokio::test]
async fn a_render_over_its_deadline_fails_and_the_browser_survives() {
	// No warm-up: it would hit the same 1 ms deadline.
	let renderer = Renderer::new(config(1, Duration::from_millis(1)));
	let error = renderer
		.render(&request("<p>x</p>", 300, 1.0))
		.await
		.unwrap_err();
	if renderer.browser_pid().await.is_none() {
		assert_ne!(
			std::env::var("RENDER_E2E").as_deref(),
			Ok("1"),
			"Chromium unavailable"
		);
		return;
	}
	assert_eq!(error.status, 500);
	assert_eq!(error.body.why.as_deref(), Some("Render exceeded 1ms"));
	assert!(
		renderer.browser_usable().await,
		"a slow page must not cost the browser"
	);
}

/// A few renders run, a bounded number wait, the rest get 503 at once.
#[tokio::test]
async fn excess_renders_are_refused_with_503() {
	let Some(renderer) = renderer_with(config(1, RENDER_TIMEOUT)).await else {
		return;
	};
	let req = request("<p>queued</p>", 300, 1.0);
	let results = join_all((0..20).map(|_| renderer.render(&req))).await;
	let busy = results
		.iter()
		.filter(|r| r.as_ref().is_err_and(|e| e.status == 503))
		.count();
	let ok = results.iter().filter(|r| r.is_ok()).count();
	assert_eq!((ok, busy), (17, 3));
}

/// A crashed browser is replaced, and the render that found it dead is
/// retried rather than failed.
#[tokio::test]
async fn a_crashed_browser_is_relaunched() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let pid = renderer.browser_pid().await.expect("a live browser");
	let status = std::process::Command::new("kill")
		.args(["-9", &pid.to_string()])
		.status()
		.unwrap();
	assert!(status.success());
	tokio::time::sleep(Duration::from_millis(200)).await;

	let bytes = renderer
		.render(&request("<p>after crash</p>", 300, 1.0))
		.await
		.unwrap();
	assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
	let new_pid = renderer.browser_pid().await.expect("a relaunched browser");
	assert_ne!(new_pid, pid);
}

/// Renders don't leak state into each other (fresh context each time).
#[tokio::test]
async fn each_render_gets_a_fresh_context() {
	let Some(renderer) = renderer().await else {
		return;
	};
	let a = renderer
		.render(&request(
			r#"<div style="height:40px;background:#f00"></div>"#,
			200,
			1.0,
		))
		.await
		.unwrap();
	let b = renderer
		.render(&request(
			r#"<div style="height:40px;background:#00f"></div>"#,
			200,
			1.0,
		))
		.await
		.unwrap();
	assert_eq!(decode_png(&a).pixel(5, 5), [255, 0, 0, 255]);
	assert_eq!(decode_png(&b).pixel(5, 5), [0, 0, 255, 255]);
}
