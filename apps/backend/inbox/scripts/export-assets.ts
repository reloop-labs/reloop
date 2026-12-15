/**
 * Writes `assets/code-samples.json`: the OpenAPI `x-codeSamples` from
 * `packages/code-samples/src/inbox`, keyed by the operationIds the
 * TypeScript service generated (the docs site names pages after them). The
 * Rust service embeds the file at build time.
 *
 *   bun scripts/export-assets.ts           regenerate it
 *   bun scripts/export-assets.ts --check   exit 1 if it is stale
 */
import * as samples from "../../../../packages/code-samples/src/inbox/index.ts";

const operationIds: Record<string, string> = {
	listMailboxesXCodeSamples: "getApiInboxV1MailboxesList",
	getMailboxXCodeSamples: "getApiInboxV1MailboxesById",
	updateMailboxXCodeSamples: "patchApiInboxV1MailboxesById",
	deleteMailboxXCodeSamples: "deleteApiInboxV1MailboxesById",
	createMailboxXCodeSamples: "postApiInboxV1MailboxesCreate",
	listMessagesXCodeSamples: "getApiInboxV1Messages",
	listSentMessagesXCodeSamples: "getApiInboxV1MessagesSent",
	getMessageXCodeSamples: "getApiInboxV1MessagesById",
	updateMessageXCodeSamples: "patchApiInboxV1MessagesById",
	deleteMessageXCodeSamples: "deleteApiInboxV1MessagesById",
	batchGetMessagesXCodeSamples: "postApiInboxV1MessagesBatch",
	getMessageAttachmentXCodeSamples:
		"getApiInboxV1MessagesByIdAttachmentsByAttachmentId",
	getRawMessageXCodeSamples: "getApiInboxV1MessagesByIdRaw",
	markMessageReadXCodeSamples: "patchApiInboxV1MessagesByIdRead",
	toggleMessageStarXCodeSamples: "patchApiInboxV1MessagesByIdStar",
	sendMessageXCodeSamples: "postApiInboxV1MessagesSend",
	cancelPendingXCodeSamples: "postApiInboxV1MessagesPendingByIdCancel",
	replyToMessageXCodeSamples: "postApiInboxV1MessagesByIdReply",
	replyAllToMessageXCodeSamples: "postApiInboxV1MessagesByIdReply-all",
	forwardMessageXCodeSamples: "postApiInboxV1MessagesByIdForward",
	listThreadsXCodeSamples: "getApiInboxV1Threads",
	batchThreadsXCodeSamples: "postApiInboxV1ThreadsBatch",
	getThreadXCodeSamples: "getApiInboxV1ThreadsById",
	updateThreadXCodeSamples: "patchApiInboxV1ThreadsById",
	deleteThreadXCodeSamples: "deleteApiInboxV1ThreadsById",
	getThreadAttachmentXCodeSamples:
		"getApiInboxV1ThreadsByIdAttachmentsByAttachmentId",
	markThreadReadXCodeSamples: "patchApiInboxV1ThreadsByIdRead",
	toggleThreadStarXCodeSamples: "patchApiInboxV1ThreadsByIdStar",
	archiveThreadXCodeSamples: "postApiInboxV1ThreadsByIdArchive",
	trashThreadXCodeSamples: "postApiInboxV1ThreadsByIdTrash",
	restoreThreadXCodeSamples: "postApiInboxV1ThreadsByIdRestore",
};

const entries = Object.entries(samples).filter(([name]) =>
	name.endsWith("XCodeSamples"),
);
const unmapped = entries.filter(([name]) => !(name in operationIds));
if (unmapped.length > 0) {
	console.error(
		`No operationId for: ${unmapped.map(([n]) => n).join(", ")}. Add them to scripts/export-assets.ts.`,
	);
	process.exit(1);
}

const generated = `${JSON.stringify(
	Object.fromEntries(
		entries.map(([name, value]) => [operationIds[name] as string, value]),
	),
	null,
	"\t",
)}\n`;

const path = new URL("../assets/code-samples.json", import.meta.url).pathname;
if (process.argv.includes("--check")) {
	const file = Bun.file(path);
	const committed = (await file.exists()) ? await file.text() : "";
	if (committed !== generated) {
		console.error(
			"apps/backend/inbox/assets/code-samples.json is out of date. Run `bun apps/backend/inbox/scripts/export-assets.ts` and commit the result.",
		);
		process.exit(1);
	}
} else {
	await Bun.write(path, generated);
	console.log(`Wrote ${path}`);
}
