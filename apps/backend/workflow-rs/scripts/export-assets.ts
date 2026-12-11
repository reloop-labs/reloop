/**
 * Writes `assets/code-samples.json`: the OpenAPI `x-codeSamples` from
 * `packages/code-samples/src/workflow`, keyed by the operationIds the
 * TypeScript service generated (the docs site names pages after them). The
 * Rust service embeds the file at build time.
 *
 *   bun scripts/export-assets.ts           regenerate it
 *   bun scripts/export-assets.ts --check   exit 1 if it is stale
 */
import * as samples from "../../../../packages/code-samples/src/workflow/index.ts";

const operationIds: Record<string, string> = {
	createAutomationXCodeSamples: "postApiWorkflowV1Automations",
	listAutomationsXCodeSamples: "getApiWorkflowV1Automations",
	getAutomationXCodeSamples: "getApiWorkflowV1AutomationsByAutomation_id",
	updateAutomationXCodeSamples: "patchApiWorkflowV1AutomationsByAutomation_id",
	deleteAutomationXCodeSamples: "deleteApiWorkflowV1AutomationsByAutomation_id",
	activateAutomationXCodeSamples:
		"postApiWorkflowV1AutomationsByAutomation_idActivate",
	pauseAutomationXCodeSamples: "postApiWorkflowV1AutomationsByAutomation_idPause",
	enrollContactXCodeSamples: "postApiWorkflowV1AutomationsByAutomation_idEnroll",
	listEnrollmentsXCodeSamples:
		"getApiWorkflowV1AutomationsByAutomation_idEnrollments",
	getEnrollmentXCodeSamples:
		"getApiWorkflowV1AutomationsByAutomation_idEnrollmentsByEnrollment_id",
	createEventXCodeSamples: "postApiWorkflowV1Events",
	listEventsXCodeSamples: "getApiWorkflowV1Events",
	getEventXCodeSamples: "getApiWorkflowV1EventsByEvent_id",
	updateEventXCodeSamples: "patchApiWorkflowV1EventsByEvent_id",
	deleteEventXCodeSamples: "deleteApiWorkflowV1EventsByEvent_id",
	trackEventXCodeSamples: "postApiWorkflowV1EventsTrack",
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
			"apps/backend/workflow-rs/assets/code-samples.json is out of date. Run `bun apps/backend/workflow-rs/scripts/export-assets.ts` and commit the result.",
		);
		process.exit(1);
	}
} else {
	await Bun.write(path, generated);
	console.log(`Wrote ${path}`);
}
