import { describe, expect, test } from "bun:test";
import type { AutomationGraph } from "@reloop/db/schema";
import {
	extractTriggerEvent,
	getFirstActionNodeIds,
	graphStructureProblems,
	hasCycle,
	MAX_GRAPH_NODES,
	parseDelayData,
	validateAutomationGraph,
} from "./graph";

function graph(partial: Partial<AutomationGraph>): AutomationGraph {
	return {
		nodes: partial.nodes ?? [],
		edges: partial.edges ?? [],
	};
}

const trigger = {
	id: "trigger",
	type: "trigger",
	position: { x: 0, y: 0 },
	data: { eventKey: "user.signed_up" },
};

const send = {
	id: "send-1",
	type: "send_email",
	position: { x: 0, y: 120 },
	data: {
		to: "{{contact.email}}",
		from: "hello@example.com",
		subject: "Welcome",
	},
};

describe("validateAutomationGraph", () => {
	test("accepts a linear signup drip", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [trigger, send],
				edges: [{ id: "e1", source: "trigger", target: "send-1" }],
			}),
		);
		expect(result.isValid).toBe(true);
		expect(result.triggerEvent).toBe("user.signed_up");
	});

	test("requires a custom event on the trigger", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [{ ...trigger, data: {} }, send],
				edges: [{ id: "e1", source: "trigger", target: "send-1" }],
			}),
		);
		expect(result.isValid).toBe(false);
		expect(result.errors.some((e) => e.includes("custom event"))).toBe(true);
	});

	test("requires From on send email steps", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [
					trigger,
					{
						...send,
						data: { to: "{{contact.email}}", subject: "Welcome" },
					},
				],
				edges: [{ id: "e1", source: "trigger", target: "send-1" }],
			}),
		);
		expect(result.isValid).toBe(false);
		expect(result.errors.some((e) => e.includes("From"))).toBe(true);
	});

	test("accepts a template-only send email step", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [trigger, { ...send, data: { templateId: "tmpl_123" } }],
				edges: [{ id: "e1", source: "trigger", target: "send-1" }],
			}),
		);
		expect(result.isValid).toBe(true);
	});
});

describe("getFirstActionNodeIds", () => {
	test("follows edges from the trigger even if its id is not 'trigger'", () => {
		const result = getFirstActionNodeIds(
			graph({
				nodes: [{ ...trigger, id: "start" }, send],
				edges: [{ id: "e1", source: "start", target: "send-1" }],
			}),
		);
		expect(result).toEqual(["send-1"]);
	});
});

describe("validateAutomationGraph conditions", () => {
	test("accepts a condition with a Yes path", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [
					trigger,
					{
						id: "cond",
						type: "condition",
						position: { x: 0, y: 80 },
						data: { field: "event.plan", operator: "eq", value: "pro" },
					},
					send,
				],
				edges: [
					{ id: "e0", source: "trigger", target: "cond" },
					{
						id: "e1",
						source: "cond",
						target: "send-1",
						sourceHandle: "yes",
					},
				],
			}),
		);
		expect(result.isValid).toBe(true);
	});

	test("rejects a condition with no branches", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [
					trigger,
					{
						id: "cond",
						type: "condition",
						position: { x: 0, y: 80 },
						data: { field: "status", operator: "eq", value: "subscribed" },
					},
				],
				edges: [{ id: "e0", source: "trigger", target: "cond" }],
			}),
		);
		expect(result.isValid).toBe(false);
		expect(result.errors.some((e) => e.includes("Yes or No"))).toBe(true);
	});
});

describe("extractTriggerEvent", () => {
	test("prefers eventKey over eventId", () => {
		expect(
			extractTriggerEvent(
				graph({
					nodes: [
						{
							...trigger,
							data: { eventKey: "user.signed_up", eventId: "evt_old" },
						},
					],
				}),
			),
		).toBe("user.signed_up");
	});
});

describe("graph safety rules", () => {
	const delay = (id: string, amount = 0) => ({
		id,
		type: "delay",
		position: { x: 0, y: 0 },
		data: { amount, unit: "minutes" },
	});

	test("rejects a send → delay → send loop", () => {
		const result = validateAutomationGraph(
			graph({
				nodes: [trigger, send, delay("wait")],
				edges: [
					{ id: "e1", source: "trigger", target: "send-1" },
					{ id: "e2", source: "send-1", target: "wait" },
					{ id: "e3", source: "wait", target: "send-1" },
				],
			}),
		);
		expect(result.isValid).toBe(false);
		expect(result.errors.join(" ")).toContain("loop back");
	});

	test("rejects self-loops, fan-in, fan-out and dangling edges", () => {
		const problems = graphStructureProblems(
			graph({
				nodes: [trigger, send, delay("a"), delay("b")],
				edges: [
					{ id: "e1", source: "trigger", target: "send-1" },
					{ id: "e2", source: "send-1", target: "a" },
					{ id: "e3", source: "send-1", target: "b" },
					{ id: "e4", source: "a", target: "b" },
					{ id: "e5", source: "b", target: "b" },
					{ id: "e6", source: "b", target: "ghost" },
				],
			}),
		);
		const text = problems.join(" ");
		expect(text).toContain("more than one next step");
		expect(text).toContain("more than one incoming");
		expect(text).toContain("connect to itself");
		expect(text).toContain("doesn't exist");
	});

	test("caps the number of steps", () => {
		const nodes = [
			trigger,
			...Array.from({ length: MAX_GRAPH_NODES }, (_, i) => delay(`d${i}`)),
		];
		expect(graphStructureProblems(graph({ nodes })).join(" ")).toContain(
			`at most ${MAX_GRAPH_NODES} steps`,
		);
	});

	test("caps delays at 365 days", () => {
		expect(() => parseDelayData({ amount: 365, unit: "days" })).not.toThrow();
		expect(() => parseDelayData({ amount: 366, unit: "days" })).toThrow(
			"at most 365 days",
		);
		expect(() => parseDelayData({ amount: 1e300, unit: "days" })).toThrow();
	});

	test("hasCycle handles long chains without recursion", () => {
		const edges = Array.from({ length: 20_000 }, (_, i) => ({
			id: `e${i}`,
			source: `n${i}`,
			target: `n${i + 1}`,
		}));
		expect(hasCycle(edges)).toBe(false);
		expect(
			hasCycle([...edges, { id: "back", source: "n20000", target: "n0" }]),
		).toBe(true);
	});
});
