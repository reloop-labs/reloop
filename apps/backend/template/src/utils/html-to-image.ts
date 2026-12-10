import { existsSync } from "node:fs";
import { TemplateErrors } from "@be/template/error/template.error";
import { templateConfig } from "@be/template/template.config";
import { log } from "evlog";
import type { Browser, BrowserContext } from "playwright";
import { chromium } from "playwright";
import { type HtmlToImageRequest, wrapEmailHtml } from "./html-document";

const { htmlToImage: limits } = templateConfig.constants;

function resolveChromiumPath(): string | undefined {
	if (templateConfig.CHROMIUM_PATH) return templateConfig.CHROMIUM_PATH;
	if (existsSync("/usr/bin/chromium-browser"))
		return "/usr/bin/chromium-browser";
	if (existsSync("/usr/bin/chromium")) return "/usr/bin/chromium";
	return undefined;
}

/**
 * Chromium parses attacker-controlled HTML here, so the page gets nothing:
 * no JavaScript, no service workers, and no network. Remote images and
 * fonts therefore don't render in thumbnails; inline them as data: URLs.
 *
 * Network is cut three ways so one bypass isn't enough:
 *  1. every request the page makes is aborted unless it is a data: URL;
 *  2. DNS resolves nothing (covers dns-prefetch/preconnect, which skip
 *     request interception);
 *  3. all traffic is sent to a dead proxy (covers IP literals).
 * WebSocket/WebRTC need script, which is disabled.
 */
const NETWORK_KILL_ARGS = [
	"--host-resolver-rules=MAP * ~NOTFOUND",
	"--proxy-server=http://127.0.0.1:9",
	// By default Chromium bypasses the proxy for loopback; don't.
	"--proxy-bypass-list=<-loopback>",
	"--disable-background-networking",
	"--disable-component-update",
	"--disable-domain-reliability",
	"--disable-sync",
	"--no-pings",
	"--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
];

const BASE_ARGS = [
	"--disable-dev-shm-usage",
	"--disable-gpu",
	"--font-render-hinting=none",
	"--hide-scrollbars",
	"--no-first-run",
];

/**
 * The sandbox is on by default. Chromium refuses it when running as root, or
 * when the container's seccomp profile blocks user namespaces; then we retry
 * once without it (unless CHROMIUM_REQUIRE_SANDBOX=1) so thumbnails keep
 * working. CHROMIUM_NO_SANDBOX=1 skips the sandboxed attempt.
 */
export function launchArgs(sandbox: boolean): string[] {
	return [
		...BASE_ARGS,
		...NETWORK_KILL_ARGS,
		...(sandbox ? [] : ["--no-sandbox", "--disable-setuid-sandbox"]),
	];
}

/** Only inline content may load; everything else is aborted. */
export function isAllowedRenderUrl(url: string): boolean {
	let parsed: URL;
	try {
		parsed = new URL(url);
	} catch {
		return false;
	}
	return (
		parsed.protocol === "data:" ||
		(parsed.protocol === "about:" && parsed.pathname === "blank")
	);
}

async function blockNetwork(context: BrowserContext): Promise<void> {
	await context.route("**/*", async (route) => {
		if (isAllowedRenderUrl(route.request().url())) {
			await route.continue();
			return;
		}
		await route.abort("blockedbyclient");
	});
}

/**
 * Device-pixel budget per screenshot (~100 MB RGBA). Without it a
 * 2000px-wide page at 3x scale and 8000px tall is ~0.5 GB per render.
 */
export const MAX_RENDER_PIXELS = 25_000_000;
const MAX_CSS_HEIGHT = 8_000;

export function maxRenderHeight(width: number, scale: number): number {
	const byBudget = Math.floor(MAX_RENDER_PIXELS / (width * scale * scale));
	return Math.max(1, Math.min(MAX_CSS_HEIGHT, byBudget));
}

/** Bounded concurrency: a few renders at once, a short queue, then 503. */
const MAX_CONCURRENT_RENDERS = Math.max(
	1,
	Number(process.env.HTML_TO_IMAGE_CONCURRENCY) || 2,
);
const MAX_QUEUED_RENDERS = 16;
let activeRenders = 0;
const renderQueue: Array<() => void> = [];

async function acquireRenderSlot(): Promise<() => void> {
	if (activeRenders >= MAX_CONCURRENT_RENDERS) {
		if (renderQueue.length >= MAX_QUEUED_RENDERS) {
			throw TemplateErrors.htmlToImageBusy();
		}
		await new Promise<void>((resolve) => renderQueue.push(resolve));
	}
	activeRenders++;
	let released = false;
	return () => {
		if (released) return;
		released = true;
		activeRenders--;
		renderQueue.shift()?.();
	};
}

let browserPromise: Promise<Browser> | null = null;

async function launchBrowser(): Promise<Browser> {
	const executablePath = resolveChromiumPath();
	const launch = (sandbox: boolean) => {
		log.info({
			message: "Launching Chromium for HTML-to-image",
			executablePath: executablePath ?? "playwright-bundled",
			sandbox,
		});
		return chromium.launch({
			headless: true,
			executablePath,
			chromiumSandbox: sandbox,
			args: launchArgs(sandbox),
		});
	};

	try {
		if (process.env.CHROMIUM_NO_SANDBOX === "1") return await launch(false);
		try {
			return await launch(true);
		} catch (error) {
			if (process.env.CHROMIUM_REQUIRE_SANDBOX === "1") throw error;
			log.warn({
				message:
					"Chromium sandbox unavailable; falling back to --no-sandbox. Run as a non-root user with user namespaces allowed to keep the sandbox.",
				error: error instanceof Error ? error.message : String(error),
			});
			return await launch(false);
		}
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		throw TemplateErrors.htmlToImageFailed(
			`Could not launch Chromium: ${reason}. Install Chromium (or set CHROMIUM_PATH) and retry.`,
		);
	}
}

async function getBrowser(): Promise<Browser> {
	if (!browserPromise) {
		browserPromise = launchBrowser().catch((error) => {
			browserPromise = null;
			throw error;
		});
	}

	const browser = await browserPromise;
	if (!browser.isConnected()) {
		browserPromise = null;
		return getBrowser();
	}
	return browser;
}

/** Warm the browser so the first API request is not a cold Chromium launch. */
export async function warmHtmlToImageRenderer(): Promise<void> {
	try {
		await getBrowser();
	} catch (error) {
		log.warn({
			message:
				"HTML-to-image Chromium is not ready; it will retry on first request",
			error: error instanceof Error ? error.message : String(error),
		});
	}
}

export async function closeHtmlToImageRenderer(): Promise<void> {
	if (!browserPromise) return;
	try {
		const browser = await browserPromise;
		await browser.close();
	} catch {
		// Already gone.
	} finally {
		browserPromise = null;
	}
}

export async function renderHtmlToImage(
	request: HtmlToImageRequest,
): Promise<Uint8Array> {
	const release = await acquireRenderSlot();
	try {
		return await renderWithDeadline(request);
	} finally {
		release();
	}
}

async function renderWithDeadline(
	request: HtmlToImageRequest,
): Promise<Uint8Array> {
	const pageHtml = wrapEmailHtml(request.html, request.width);
	const browser = await getBrowser();
	const context = await browser.newContext({
		viewport: { width: request.width, height: 800 },
		deviceScaleFactor: request.scale,
		colorScheme: "light",
		javaScriptEnabled: false,
		serviceWorkers: "block",
		acceptDownloads: false,
	});

	// One deadline for the whole render, not per step: closing the context
	// aborts whatever step is still running.
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = new Promise<never>((_, reject) => {
		timer = setTimeout(
			() => reject(new Error(`Render exceeded ${limits.timeoutMs}ms`)),
			limits.timeoutMs,
		);
	});

	const render = async (): Promise<Uint8Array> => {
		await blockNetwork(context);
		const page = await context.newPage();
		page.setDefaultTimeout(limits.timeoutMs);
		await page.setContent(pageHtml, {
			waitUntil: "load",
			timeout: limits.timeoutMs,
		});

		// Runs in Playwright's own evaluation context; page scripts stay off.
		const contentHeight = await page.evaluate(() => {
			const el = document.documentElement;
			return Math.max(el.scrollHeight, el.offsetHeight, 1);
		});
		await page.setViewportSize({
			width: request.width,
			height: Math.min(
				Math.ceil(contentHeight),
				maxRenderHeight(request.width, request.scale),
			),
		});

		// Viewport-only (not fullPage) so the pixel budget above holds.
		const buffer = await page.screenshot({
			type: request.format,
			fullPage: false,
			omitBackground: false,
			...(request.format === "png" ? {} : { quality: request.quality }),
		});
		return new Uint8Array(buffer);
	};

	try {
		return await Promise.race([render(), deadline]);
	} catch (error) {
		const reason = error instanceof Error ? error.message : String(error);
		log.error({
			message: "HTML-to-image render failed",
			error: reason,
		});
		throw TemplateErrors.htmlToImageFailed(reason);
	} finally {
		clearTimeout(timer);
		await context.close().catch(() => {});
	}
}
