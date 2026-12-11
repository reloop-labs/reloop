/**
 * Renders every fixture with the TypeScript service's renderer
 * (`apps/backend/template/src/utils/html-to-image.ts`, Playwright) and writes
 * `<name>.ts.png` next to it, plus the browser and platform into
 * `reference.json`. The Rust pixel-diff test (`render::tests`) compares its
 * own renders against these, so regenerate them only when the reference
 * renderer or the fixtures change:
 *
 *   CHROMIUM_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
 *     bun apps/backend/template-rs/src/render/fixtures/generate.ts
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { chromium } from "playwright";
import { parseHtmlToImageRequest } from "../../../../template/src/utils/html-document";
import {
	closeHtmlToImageRenderer,
	renderHtmlToImage,
} from "../../../../template/src/utils/html-to-image";

type Case = { name: string; width: number; scale: number };

const dir = import.meta.dir;
const { cases } = JSON.parse(
	readFileSync(join(dir, "manifest.json"), "utf8"),
) as { cases: Case[] };

for (const c of cases) {
	const html = readFileSync(join(dir, `${c.name}.html`), "utf8");
	const request = parseHtmlToImageRequest({
		html,
		width: c.width,
		scale: c.scale,
		format: "png",
	});
	const bytes = await renderHtmlToImage(request);
	writeFileSync(join(dir, `${c.name}.ts.png`), bytes);
	console.log(`${c.name}: ${bytes.byteLength} bytes`);
}
await closeHtmlToImageRenderer();

// Which browser drew them: the Rust test only compares on the same one.
const browser = await chromium.launch({
	executablePath: process.env.CHROMIUM_PATH || undefined,
});
const version = browser.version();
await browser.close();
writeFileSync(
	join(dir, "reference.json"),
	`${JSON.stringify({ browserVersion: version, platform: process.platform }, null, 2)}\n`,
);
console.log(`reference: ${version} on ${process.platform}`);
