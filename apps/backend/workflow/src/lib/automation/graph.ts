import { parseConditionData } from "@be/workflow/lib/automation/condition";
import type { AutomationGraph } from "@reloop/db/schema";

export const TRIGGER_NODE_ID = "trigger";

export type DelayUnit = "minutes" | "hours" | "days";

export type DelayNodeData = {
	amount: number;
	unit: DelayUnit;
};

export type SendEmailNodeData = {
	/** Template selected in the node picker (source of To/From/Subject). */
	templateId?: string;
	/** Legacy fields (kept for older nodes; new nodes use the template). */
	to?: string;
	subject?: string;
	from?: string;
	html?: string;
	text?: string;
};

export type GraphNode = AutomationGraph["nodes"][number];
export type GraphEdge = AutomationGraph["edges"][number];

export function emptyGraph(): AutomationGraph {
	return {
		nodes: [
			{
				id: TRIGGER_NODE_ID,
				type: "trigger",
				position: { x: 220, y: 60 },
				data: {},
			},
		],
		edges: [],
	};
}

/**
 * Resolve the custom event key from the trigger node.
 * Prefers `eventKey`; falls back to `eventId` for older drafts.
 */
export function extractTriggerEvent(
	graph: AutomationGraph,
): string | undefined {
	const trigger = findTriggerNode(graph);
	const eventKey = trigger?.data?.eventKey;
	if (typeof eventKey === "string" && eventKey.length > 0) return eventKey;
	const eventId = trigger?.data?.eventId;
	return typeof eventId === "string" && eventId.length > 0
		? eventId
		: undefined;
}

export function getOutgoingTargets(
	graph: AutomationGraph,
	nodeId: string,
): string[] {
	return graph.edges.filter((e) => e.source === nodeId).map((e) => e.target);
}

export function findNode(
	graph: AutomationGraph,
	nodeId: string,
): GraphNode | undefined {
	return graph.nodes.find((n) => n.id === nodeId);
}

export function findTriggerNode(graph: AutomationGraph): GraphNode | undefined {
	return graph.nodes.find(
		(n) => n.id === TRIGGER_NODE_ID || n.type === "trigger",
	);
}

/** First action node(s) after the trigger (linear sequences take the first edge). */
export function getFirstActionNodeIds(graph: AutomationGraph): string[] {
	const trigger = findTriggerNode(graph);
	if (!trigger) return [];
	return getOutgoingTargets(graph, trigger.id);
}

/**
 * Longest single delay. Without a cap a huge amount overflows `Date` and the
 * step-run insert throws after the enrollment committed, stranding the run.
 */
export const MAX_DELAY_MS = 365 * 86_400_000;

/** Graph size caps: activation and the enrollment view do work per node. */
export const MAX_GRAPH_NODES = 100;
export const MAX_GRAPH_EDGES = 200;

export function parseDelayData(data: Record<string, unknown>): DelayNodeData {
	const amount = Number(data.amount);
	const unit = data.unit as DelayUnit;
	if (!Number.isFinite(amount) || amount < 0) {
		throw new Error("Delay amount must be a non-negative number");
	}
	if (unit !== "minutes" && unit !== "hours" && unit !== "days") {
		throw new Error("Delay unit must be minutes, hours, or days");
	}
	if (delayToMs({ amount, unit }) > MAX_DELAY_MS) {
		throw new Error("Delay can be at most 365 days");
	}
	return { amount, unit };
}

export function delayToMs(data: DelayNodeData): number {
	const mult =
		data.unit === "days"
			? 86_400_000
			: data.unit === "hours"
				? 3_600_000
				: 60_000;
	return Math.max(0, Math.floor(data.amount * mult));
}

/** True when following edges can return to a node already on the path. */
export function hasCycle(edges: AutomationGraph["edges"]): boolean {
	const next = new Map<string, string[]>();
	for (const e of edges) {
		next.set(e.source, [...(next.get(e.source) ?? []), e.target]);
	}
	const state = new Map<string, "visiting" | "done">();
	// Iterative DFS: a recursive one could overflow the stack on a long chain.
	for (const start of next.keys()) {
		if (state.has(start)) continue;
		const stack: { id: string; i: number }[] = [{ id: start, i: 0 }];
		state.set(start, "visiting");
		while (stack.length > 0) {
			const top = stack[stack.length - 1] as { id: string; i: number };
			const targets = next.get(top.id) ?? [];
			if (top.i >= targets.length) {
				state.set(top.id, "done");
				stack.pop();
				continue;
			}
			const target = targets[top.i++] as string;
			const seen = state.get(target);
			if (seen === "visiting") return true;
			if (seen === "done") continue;
			state.set(target, "visiting");
			stack.push({ id: target, i: 0 });
		}
	}
	return false;
}

const branchOf = (edge: GraphEdge): string | undefined => {
	const handle = edge.sourceHandle ?? edge.data?.branch;
	return typeof handle === "string" ? handle : undefined;
};

/**
 * Shape rules every stored graph must follow, draft or not. The engine walks
 * edges until it runs out of them, so a loop (`send → delay(0) → send`) would
 * email a contact forever; the steps API already refused one, but a raw
 * `graph` used to skip the check. Dashboard drafts are always trees, so
 * these never reject anything the editor can draw.
 */
export function graphStructureProblems(graph: AutomationGraph): string[] {
	if (!Array.isArray(graph?.nodes) || !Array.isArray(graph?.edges)) {
		return ["Graph must include nodes and edges."];
	}
	const errors: string[] = [];
	if (graph.nodes.length > MAX_GRAPH_NODES) {
		errors.push(`A workflow can have at most ${MAX_GRAPH_NODES} steps.`);
	}
	if (graph.edges.length > MAX_GRAPH_EDGES) {
		errors.push(`A workflow can have at most ${MAX_GRAPH_EDGES} connections.`);
	}
	if (errors.length > 0) return errors;

	const byId = new Map<string, GraphNode>();
	for (const node of graph.nodes) {
		if (byId.has(node.id)) {
			errors.push(`Step id "${node.id}" is used more than once.`);
		}
		byId.set(node.id, node);
	}

	const incoming = new Set<string>();
	const exits = new Set<string>();
	for (const edge of graph.edges) {
		const source = byId.get(edge.source);
		const target = byId.get(edge.target);
		if (!source || !target) {
			errors.push(
				`Connection "${edge.source}" → "${edge.target}" points to a step that doesn't exist.`,
			);
			continue;
		}
		if (edge.source === edge.target) {
			errors.push(`Step "${edge.source}" can't connect to itself.`);
			continue;
		}
		if (target.type === "trigger") {
			errors.push("Nothing can connect into the trigger.");
			continue;
		}
		if (incoming.has(edge.target)) {
			errors.push(
				`Step "${edge.target}" has more than one incoming connection.`,
			);
		}
		incoming.add(edge.target);

		const branch = source.type === "condition" ? branchOf(edge) : undefined;
		if (source.type === "condition" && branch !== "yes" && branch !== "no") {
			errors.push(
				`Connections from condition "${edge.source}" must be its Yes or No path.`,
			);
			continue;
		}
		const exit = `${edge.source}:${branch ?? ""}`;
		if (exits.has(exit)) {
			errors.push(
				branch
					? `Condition "${edge.source}" has more than one ${branch === "yes" ? "Yes" : "No"} path.`
					: `Step "${edge.source}" has more than one next step.`,
			);
		}
		exits.add(exit);
	}

	if (hasCycle(graph.edges)) {
		errors.push("Connections can't loop back to an earlier step.");
	}
	return errors;
}

export interface GraphValidationResult {
	isValid: boolean;
	errors: string[];
	triggerEvent?: string;
}

export function validateAutomationGraph(
	graph: AutomationGraph,
): GraphValidationResult {
	const errors: string[] = graphStructureProblems(graph);
	// Unusable shape (or too big to walk cheaply): stop before the per-node checks.
	if (errors.length > 0) return { isValid: false, errors };
	const trigger = findTriggerNode(graph);

	if (!trigger) {
		errors.push("Workflow must include a trigger node.");
		return { isValid: false, errors };
	}

	// Custom event key (org-defined), not a platform webhook-events id
	const eventId =
		typeof trigger.data?.eventKey === "string" && trigger.data.eventKey
			? trigger.data.eventKey
			: typeof trigger.data?.eventId === "string"
				? trigger.data.eventId
				: "";
	if (!eventId) {
		errors.push("Select a custom event trigger.");
	}

	const actionNodes = graph.nodes.filter(
		(n) =>
			n.type === "delay" || n.type === "send_email" || n.type === "condition",
	);
	if (actionNodes.length === 0) {
		errors.push("Add at least one Delay, Condition, or Send email step.");
	}

	const reachable = new Set<string>();
	const stack = [trigger.id];
	const adjacency = new Map<string, string[]>();
	for (const edge of graph.edges) {
		const targets = adjacency.get(edge.source) ?? [];
		targets.push(edge.target);
		adjacency.set(edge.source, targets);
	}
	while (stack.length > 0) {
		const id = stack.pop();
		if (!id || reachable.has(id)) continue;
		reachable.add(id);
		for (const next of adjacency.get(id) ?? []) {
			if (!reachable.has(next)) stack.push(next);
		}
	}

	const disconnected = actionNodes.filter((n) => !reachable.has(n.id));
	if (disconnected.length > 0) {
		errors.push("Connect the trigger to every step.");
	}

	for (const node of graph.nodes) {
		if (node.type === "delay") {
			try {
				parseDelayData(node.data ?? {});
			} catch (e) {
				errors.push(
					`Delay step "${node.id}": ${e instanceof Error ? e.message : String(e)}`,
				);
			}
		}
		if (node.type === "send_email") {
			const templateId =
				typeof node.data?.templateId === "string"
					? node.data.templateId.trim()
					: "";
			if (templateId) continue;
			const to = String(node.data?.to ?? "").trim();
			const subject = String(node.data?.subject ?? "").trim();
			const from = String(node.data?.from ?? "").trim();
			if (!to) errors.push(`Send email step "${node.id}" needs a To address.`);
			if (!from)
				errors.push(`Send email step "${node.id}" needs a From address.`);
			if (!subject)
				errors.push(`Send email step "${node.id}" needs a Subject.`);
		}
		if (node.type === "condition") {
			try {
				parseConditionData(node.data ?? {});
			} catch (e) {
				errors.push(
					`Condition step "${node.id}": ${e instanceof Error ? e.message : String(e)}`,
				);
			}
			const yes = graph.edges.some(
				(e) =>
					e.source === node.id &&
					(e.sourceHandle === "yes" || e.data?.branch === "yes"),
			);
			const no = graph.edges.some(
				(e) =>
					e.source === node.id &&
					(e.sourceHandle === "no" || e.data?.branch === "no"),
			);
			if (!yes && !no) {
				errors.push(
					`Condition step "${node.id}" needs a Yes or No path connected.`,
				);
			}
		}
	}

	return {
		isValid: errors.length === 0,
		errors,
		triggerEvent: eventId || undefined,
	};
}
