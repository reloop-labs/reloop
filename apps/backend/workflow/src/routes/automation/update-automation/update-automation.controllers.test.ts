import { describe, expect, test } from "bun:test";
import { updateAutomationController } from "./update-automation.controllers";

const loopGraph = {
	nodes: [
		{
			id: "trigger",
			type: "trigger",
			position: { x: 0, y: 0 },
			data: { eventKey: "trigger.signup" },
		},
		{
			id: "send",
			type: "send_email",
			position: { x: 0, y: 0 },
			data: { templateId: "tpl_1" },
		},
		{
			id: "wait",
			type: "delay",
			position: { x: 0, y: 0 },
			data: { amount: 0, unit: "minutes" },
		},
	],
	edges: [
		{ id: "e1", source: "trigger", target: "send" },
		{ id: "e2", source: "send", target: "wait" },
		{ id: "e3", source: "wait", target: "send" },
	],
};

describe("PATCH /v1/automations/:id with a raw graph", () => {
	test("refuses a looping graph, even for a draft", async () => {
		// Rejected before any lookup, so no database row is needed.
		const error = await updateAutomationController({
			organizationId: "org_none",
			userId: "user_none",
			automationId: "auto_none",
			graph: loopGraph,
		}).catch((e: unknown) => e);
		expect(error).toMatchObject({ status: 400 });
		expect(String((error as { why?: string }).why)).toContain("loop back");
	});
});
