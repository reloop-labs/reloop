/**
 * Writes the TypeScript-owned data this Rust service embeds at build time:
 *
 * - `assets/webhook-events.json`: the event catalog from
 *   `packages/webhook-events` (`{ id, isActive }` per event, catalog order).
 *   Create/update accept active ids only; trigger and test events accept any
 *   known id.
 * - `assets/code-samples.json`: the OpenAPI `x-codeSamples` from
 *   `packages/code-samples/src/webhook`, keyed by the operationIds the
 *   TypeScript service generated (the docs site names pages after them).
 *
 *   bun scripts/export-assets.ts           regenerate both files
 *   bun scripts/export-assets.ts --check   exit 1 if either is stale
 */
import {
	type WebhookSampleKey,
	webhookSamples,
} from "../../../../packages/code-samples/src/webhook/index.ts";
import { WEBHOOK_EVENTS } from "../../../../packages/webhook-events/src/index.ts";

const operationIds: Record<WebhookSampleKey, string> = {
	createWebhook: "postApiWebhookV1",
	listWebhooks: "getApiWebhookV1",
	getWebhook: "getApiWebhookV1ByWebhook_id",
	updateWebhook: "patchApiWebhookV1ByWebhook_id",
	deleteWebhook: "deleteApiWebhookV1ById",
	triggerWebhook: "postApiWebhookV1Trigger",
	listWebhookDeliveries: "getApiWebhookV1ByWebhook_idDeliveries",
	retryWebhookDelivery: "postApiWebhookDeliveriesByDelivery_idRetry",
};

const assets = new URL("../assets/", import.meta.url).pathname;

const files: Record<string, string> = {
	"webhook-events.json": `${JSON.stringify(
		WEBHOOK_EVENTS.map((event) => ({ id: event.id, isActive: event.isActive })),
		null,
		"\t",
	)}\n`,
	"code-samples.json": `${JSON.stringify(
		Object.fromEntries(
			Object.entries(webhookSamples).map(([key, samples]) => [
				operationIds[key as WebhookSampleKey],
				samples,
			]),
		),
		null,
		"\t",
	)}\n`,
};

let stale = false;
for (const [name, generated] of Object.entries(files)) {
	const path = `${assets}${name}`;
	if (process.argv.includes("--check")) {
		const file = Bun.file(path);
		const committed = (await file.exists()) ? await file.text() : "";
		if (committed !== generated) {
			console.error(
				`apps/backend/webhook-rs/assets/${name} is out of date. Run \`bun apps/backend/webhook-rs/scripts/export-assets.ts\` and commit the result.`,
			);
			stale = true;
		}
	} else {
		await Bun.write(path, generated);
		console.log(`Wrote ${path}`);
	}
}
if (stale) process.exit(1);
