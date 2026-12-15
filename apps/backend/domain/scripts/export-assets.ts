/**
 * Writes the TypeScript-owned data this Rust service embeds at build time:
 *
 * - `assets/code-samples.json`: the OpenAPI `x-codeSamples` from
 *   `packages/code-samples/src/domain`, keyed by the operationIds the
 *   TypeScript service generated (the docs site names pages after them).
 *
 *   bun scripts/export-assets.ts           regenerate the file
 *   bun scripts/export-assets.ts --check   exit 1 if it is stale
 */
import {
	type DomainSampleKey,
	domainSamples,
} from "../../../../packages/code-samples/src/domain/index.ts";

const operationIds: Record<DomainSampleKey, string> = {
	createDomain: "postApiDomainV1Create",
	deleteDomain: "deleteApiDomainV1ByDomain_id",
	getDomainNameserver: "getApiDomainV1NameserversByDomain_id",
	getDomain: "getApiDomainV1ByDomain_id",
	listDomains: "getApiDomainV1List",
	updateDomain: "patchApiDomainV1ByDomain_id",
	verifyDns: "postApiDomainV1VerifyByDomain_id",
};

const assets = new URL("../assets/", import.meta.url).pathname;

const files: Record<string, string> = {
	"code-samples.json": `${JSON.stringify(
		Object.fromEntries(
			Object.entries(domainSamples).map(([key, samples]) => [
				operationIds[key as DomainSampleKey],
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
				`apps/backend/domain/assets/${name} is out of date. Run \`bun apps/backend/domain/scripts/export-assets.ts\` and commit the result.`,
			);
			stale = true;
		}
	} else {
		await Bun.write(path, generated);
		console.log(`Wrote ${path}`);
	}
}
if (stale) process.exit(1);
