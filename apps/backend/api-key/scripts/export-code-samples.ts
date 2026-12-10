/**
 * Writes the public OpenAPI `x-codeSamples` for this service to
 * `assets/code-samples.json`, which the Rust service embeds at build time.
 *
 * The samples are maintained in `packages/code-samples/src/api-key`. Run this
 * after changing them (`bun run samples`); CI runs it with `--check` and fails
 * when the committed JSON is out of date.
 *
 * The JSON is keyed by OpenAPI operationId. Those are the ids the TypeScript
 * service generated; the docs site names its API reference pages after them,
 * so they must not change.
 *
 *   bun scripts/export-code-samples.ts           regenerate the JSON
 *   bun scripts/export-code-samples.ts --check   exit 1 if the JSON is stale
 */
import {
	type ApiKeySampleKey,
	apiKeySamples,
} from "../../../../packages/code-samples/src/api-key/index.ts";
import type { CodeSample } from "../../../../packages/code-samples/src/types.ts";

const operationIds: Record<ApiKeySampleKey, string> = {
	createApiKey: "postApiApi-keyV1",
	listApiKeys: "getApiApi-keyV1",
	getApiKey: "getApiApi-keyV1ByApi_key_id",
	updateApiKey: "patchApiApi-keyV1ByApi_key_id",
	deleteApiKey: "deleteApiApi-keyV1ByApi_key_id",
	rotateApiKey: "postApiApi-keyV1RotateByApi_key_id",
	enableApiKey: "postApiApi-keyV1EnableByApi_key_id",
	disableApiKey: "postApiApi-keyV1DisableByApi_key_id",
};

const outputPath: string = new URL(
	"../assets/code-samples.json",
	import.meta.url,
).pathname;

// Every field of each sample (`id`, `lang`, `label`, `source`), as the
// TypeScript service published them.
const exported: Record<string, readonly CodeSample[]> = Object.fromEntries(
	Object.entries(apiKeySamples).map(([key, samples]) => [
		operationIds[key as ApiKeySampleKey],
		samples,
	]),
);

const generated = `${JSON.stringify(exported, null, "\t")}\n`;

if (process.argv.includes("--check")) {
	const file = Bun.file(outputPath);
	const committed: string = (await file.exists()) ? await file.text() : "";
	if (committed !== generated) {
		console.error(
			"apps/backend/api-key/assets/code-samples.json is out of date with packages/code-samples/src/api-key.\n" +
				"Run `bun apps/backend/api-key/scripts/export-code-samples.ts` and commit the result.",
		);
		process.exit(1);
	}
	console.log("apps/backend/api-key/assets/code-samples.json is up to date.");
} else {
	await Bun.write(outputPath, generated);
	console.log(
		`Wrote ${Object.keys(exported).length} operations to ${outputPath}`,
	);
}
