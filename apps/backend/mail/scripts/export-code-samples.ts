/**
 * Writes the public OpenAPI `x-codeSamples` for this service to
 * `assets/code-samples.json`, which the Rust service embeds at build time.
 *
 * The samples are maintained in `packages/code-samples/src/mail`. Run
 * this after changing them (`bun run samples`); CI runs it with `--check`
 * and fails when the committed JSON is out of date.
 *
 * The JSON is keyed by OpenAPI operationId. Those are the ids the
 * TypeScript service generated (Elysia: method + capitalized path segments,
 * `:param` → `ByParam`); the docs site names its API reference pages after
 * them, so Rust handlers must set `operation_id` to exactly these.
 *
 *   bun scripts/export-code-samples.ts           regenerate the JSON
 *   bun scripts/export-code-samples.ts --check   exit 1 if the JSON is stale
 */
import { mailSamples } from "../../../../packages/code-samples/src/mail/index.ts";
import type { CodeSample } from "../../../../packages/code-samples/src/types.ts";

type SampleKey = keyof typeof mailSamples;

const operationIds: Record<SampleKey, string> = {
	sendEmail: "postApiMailV1Send",
	sendBatch: "postApiMailV1SendBatch",
};

const outputPath: string = new URL(
	"../assets/code-samples.json",
	import.meta.url,
).pathname;

const exported: Record<string, readonly CodeSample[]> = Object.fromEntries(
	Object.entries(mailSamples).map(([key, samples]) => [
		operationIds[key as SampleKey],
		samples,
	]),
);

const generated = `${JSON.stringify(exported, null, "\t")}\n`;

if (process.argv.includes("--check")) {
	const file = Bun.file(outputPath);
	const committed: string = (await file.exists()) ? await file.text() : "";
	if (committed !== generated) {
		console.error(
			"apps/backend/mail/assets/code-samples.json is out of date with packages/code-samples/src/mail.\n" +
				"Run `bun apps/backend/mail/scripts/export-code-samples.ts` and commit the result.",
		);
		process.exit(1);
	}
	console.log("apps/backend/mail/assets/code-samples.json is up to date.");
} else {
	await Bun.write(outputPath, generated);
	console.log(`Wrote ${outputPath}`);
}
