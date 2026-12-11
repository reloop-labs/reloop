/**
 * Writes the public OpenAPI `x-codeSamples` for this service to
 * `assets/code-samples.json`, which the Rust service embeds at build time.
 *
 * The samples are maintained in `packages/code-samples/src/contacts`. Run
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
import { contactsSamples } from "../../../../packages/code-samples/src/contacts/index.ts";
import type { CodeSample } from "../../../../packages/code-samples/src/types.ts";

type SampleKey = keyof typeof contactsSamples;

const operationIds: Record<SampleKey, string> = {
	createChannel: "postApiContactsV1ChannelsCreate",
	deleteChannel: "deleteApiContactsV1ChannelsByChannel_id",
	getChannel: "getApiContactsV1ChannelsByChannel_id",
	listChannels: "getApiContactsV1ChannelsList",
	updateChannel: "patchApiContactsV1ChannelsByChannel_id",
	addContactToChannel: "postApiContactsV1ChannelByChannel_id",
	addContactToGroup: "postApiContactsV1GroupByGroup_id",
	createContact: "postApiContactsV1Create",
	deleteContact: "deleteApiContactsV1ByContact_id",
	getContact: "getApiContactsV1RetrieveByContact_id",
	listContacts: "getApiContactsV1List",
	removeContactFromGroup: "deleteApiContactsV1GroupByGroup_id",
	updateContactChannel: "patchApiContactsV1ChannelByChannel_id",
	updateContact: "patchApiContactsV1ByContact_id",
	createGroup: "postApiContactsV1GroupsCreate",
	deleteGroup: "deleteApiContactsV1GroupsByGroup_id",
	getGroup: "getApiContactsV1GroupsByGroup_id",
	listGroupContacts: "getApiContactsV1GroupsByGroup_idContacts",
	listGroups: "getApiContactsV1GroupsList",
	updateGroup: "patchApiContactsV1GroupsByGroup_id",
	createProperty: "postApiContactsV1PropertiesCreate",
	deleteProperty: "deleteApiContactsV1PropertiesByContact_property_id",
	listProperties: "getApiContactsV1PropertiesList",
	updateProperty: "patchApiContactsV1PropertiesByContact_property_id",
};

const outputPath: string = new URL(
	"../assets/code-samples.json",
	import.meta.url,
).pathname;

const exported: Record<string, readonly CodeSample[]> = Object.fromEntries(
	Object.entries(contactsSamples).map(([key, samples]) => [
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
			"apps/backend/contacts-rs/assets/code-samples.json is out of date with packages/code-samples/src/contacts.\n" +
				"Run `bun apps/backend/contacts-rs/scripts/export-code-samples.ts` and commit the result.",
		);
		process.exit(1);
	}
	console.log("apps/backend/contacts-rs/assets/code-samples.json is up to date.");
} else {
	await Bun.write(outputPath, generated);
	console.log(`Wrote ${outputPath}`);
}
