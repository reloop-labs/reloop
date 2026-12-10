import { afterAll, describe, expect, test } from "bun:test";
import { parseHtmlToImageRequest } from "../src/utils/html-document";
import {
	closeHtmlToImageRenderer,
	isAllowedRenderUrl,
	launchArgs,
	MAX_RENDER_PIXELS,
	maxRenderHeight,
	renderHtmlToImage,
} from "../src/utils/html-to-image";

const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47];
const runChromium = process.env.HTML_TO_IMAGE_E2E === "1";

function isPng(bytes: Uint8Array): boolean {
	return PNG_MAGIC.every((value, index) => bytes[index] === value);
}

describe("renderHtmlToImage", () => {
	afterAll(async () => {
		await closeHtmlToImageRenderer();
	});

	test.skipIf(!runChromium)(
		"renders a fragment to a PNG",
		async () => {
			const request = parseHtmlToImageRequest({
				html: "<h1>Welcome</h1><p>Thanks for signing up.</p>",
				width: 600,
				format: "png",
			});

			const bytes = await renderHtmlToImage(request);
			expect(bytes.byteLength).toBeGreaterThan(100);
			expect(isPng(bytes)).toBe(true);
		},
		30_000,
	);
});

describe("renderHtmlToImage isolation (Chromium)", () => {
	test.skipIf(!runChromium)(
		"page makes no network requests and runs no script",
		async () => {
			const hits: string[] = [];
			const server = Bun.serve({
				port: 0,
				fetch(req) {
					hits.push(new URL(req.url).pathname);
					return new Response("ok");
				},
			});
			try {
				const origin = `http://127.0.0.1:${server.port}`;
				const request = parseHtmlToImageRequest({
					html: `<img src="${origin}/img.png">
<link rel="stylesheet" href="${origin}/style.css">
<link rel="dns-prefetch" href="//internal.example">
<iframe src="${origin}/frame"></iframe>
<script>fetch("${origin}/script"); new WebSocket("ws://127.0.0.1:${server.port}/ws");</script>
<img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==">
<p>Hello</p>`,
					width: 600,
					format: "png",
				});
				const bytes = await renderHtmlToImage(request);
				expect(isPng(bytes)).toBe(true);
				// Give any stray request a moment to arrive.
				await new Promise((r) => setTimeout(r, 300));
				expect(hits).toEqual([]);
			} finally {
				server.stop(true);
			}
		},
		30_000,
	);
});

describe("isAllowedRenderUrl", () => {
	test("allows only inline content", () => {
		expect(isAllowedRenderUrl("data:image/png;base64,AAAA")).toBe(true);
		expect(isAllowedRenderUrl("about:blank")).toBe(true);
	});

	test("blocks every network URL, public or private", () => {
		for (const url of [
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
		]) {
			expect(isAllowedRenderUrl(url)).toBe(false);
		}
	});
});

describe("Chromium launch hardening", () => {
	test("keeps the sandbox unless explicitly disabled", () => {
		expect(launchArgs(true)).not.toContain("--no-sandbox");
		expect(launchArgs(false)).toContain("--no-sandbox");
	});

	test("cuts DNS and routes everything else to a dead proxy", () => {
		const args = launchArgs(true);
		expect(args).toContain("--host-resolver-rules=MAP * ~NOTFOUND");
		expect(args.some((a) => a.startsWith("--proxy-server="))).toBe(true);
		expect(args).toContain("--proxy-bypass-list=<-loopback>");
	});

	test("caps screenshot size to the pixel budget", () => {
		expect(maxRenderHeight(640, 2)).toBe(8000);
		const h = maxRenderHeight(2000, 3);
		expect(2000 * 3 * h * 3).toBeLessThanOrEqual(MAX_RENDER_PIXELS);
		expect(h).toBeGreaterThan(0);
	});
});
