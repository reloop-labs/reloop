import { sendAutomationEmail } from "@be/workflow/handlers/automation/send-email-step";
import {
	evaluateCondition,
	getBranchTarget,
	parseConditionData,
} from "@be/workflow/lib/automation/condition";
import {
	delayToMs,
	findNode,
	type GraphNode,
	getOutgoingTargets,
	parseDelayData,
	type SendEmailNodeData,
} from "@be/workflow/lib/automation/graph";
import {
	automationSendIdempotencyKey,
	MAX_SENDS_PER_CONTACT_PER_AUTOMATION,
	MAX_STEPS_PER_ENROLLMENT,
	SEND_CAP_WINDOW_MS,
} from "@be/workflow/lib/automation/limits";
import {
	GENERIC_STEP_ERROR,
	StepError,
} from "@be/workflow/lib/automation/step-error";
import { enqueueAutomationStep } from "@be/workflow/queues/automation.queue";
import { db } from "@reloop/db/client";
import type { AutomationGraph } from "@reloop/db/schema";
import * as schema from "@reloop/db/schema";
import { and, count, eq, gt, isNull } from "drizzle-orm";
import { log } from "evlog";

/** `db` or a transaction: both run the same queries. */
type Executor = Pick<typeof db, "update" | "insert" | "select">;

/** Test seams; production uses the defaults. */
export type ExecuteStepDeps = {
	sendEmail: typeof sendAutomationEmail;
	enqueue: typeof enqueueAutomationStep;
};

const defaultDeps: ExecuteStepDeps = {
	sendEmail: sendAutomationEmail,
	enqueue: enqueueAutomationStep,
};

/**
 * Proof that this worker owns a step run. `startedAt` doubles as the claim
 * token: if the sweeper hands a stale run to another worker, that worker's
 * claim gets a new `startedAt` and this one can no longer write the row.
 */
type StepClaim = { id: string; nodeId: string; startedAt: Date };

export async function executeAutomationStep(
	params: {
		enrollmentId: string;
		stepRunId: string;
		/** From the job payload; only used for logs. The row is the authority. */
		organizationId: string;
		/** No retries left: a failure now fails the step and the run. */
		finalAttempt?: boolean;
	},
	deps: ExecuteStepDeps = defaultDeps,
): Promise<void> {
	const { enrollmentId, stepRunId } = params;

	// Claim first, atomically: of two executors racing on one step run (a
	// stalled BullMQ job re-run, the sweeper, a duplicate job) only one sees
	// a row come back, so the step (and its email) runs once.
	const claim = await claimStepRun(stepRunId, enrollmentId);
	if (!claim) {
		log.info({
			message: "Step run not pending (missing, running or done) — skipped",
			stepRunId,
		});
		return;
	}

	const enrollment = await db.query.automationEnrollment.findFirst({
		where: eq(schema.automationEnrollment.id, enrollmentId),
	});
	if (!enrollment) {
		log.warn({ message: "Enrollment not found", enrollmentId });
		await finishStep(db, claim, {
			status: "skipped",
			error: "Enrollment not found",
		});
		return;
	}
	// Identity comes from the row, not from the job payload.
	const organizationId = enrollment.organizationId;

	if (enrollment.status !== "active") {
		await finishStep(db, claim, {
			status: "skipped",
			error: `Enrollment is ${enrollment.status}`,
		});
		return;
	}

	const automation = await db.query.automation.findFirst({
		where: and(
			eq(schema.automation.id, enrollment.automationId),
			eq(schema.automation.organizationId, organizationId),
		),
	});
	if (!automation || automation.deletedAt) {
		await endRun(
			claim,
			{ status: "skipped", error: "Automation missing or deleted" },
			enrollmentId,
			"cancelled",
		);
		return;
	}
	if (automation.status === "paused") {
		// v1: pausing ends runs in progress rather than holding them.
		await endRun(
			claim,
			{ status: "skipped", error: "Automation paused" },
			enrollmentId,
			"cancelled",
		);
		return;
	}

	const version = await db.query.automationVersion.findFirst({
		where: and(
			eq(schema.automationVersion.id, enrollment.versionId),
			eq(schema.automationVersion.automationId, automation.id),
		),
	});
	if (!version) {
		await endRun(
			claim,
			{ status: "failed", error: "Version not found" },
			enrollmentId,
			"failed",
		);
		return;
	}

	const graph = version.graph as AutomationGraph;
	const node = findNode(graph, claim.nodeId);
	if (!node) {
		await endRun(
			claim,
			{ status: "failed", error: "Node not found" },
			enrollmentId,
			"failed",
		);
		return;
	}

	const contact = await db.query.contact.findFirst({
		where: and(
			eq(schema.contact.id, enrollment.contactId),
			eq(schema.contact.organizationId, organizationId),
		),
	});
	if (
		!contact ||
		contact.deletedAt ||
		contact.status === "unsubscribed" ||
		contact.status === "blocked"
	) {
		await endRun(
			claim,
			{ status: "skipped", error: "Contact not sendable" },
			enrollmentId,
			"cancelled",
		);
		return;
	}

	let conditionBranch: "yes" | "no" | undefined;
	let emailLogId: string | undefined;

	try {
		if (node.type === "send_email") {
			await assertUnderSendCap(automation.id, contact.id);
			const nodeData = node.data as SendEmailNodeData;
			const result = await deps.sendEmail({
				organizationId,
				userId: automation.userId,
				contact: {
					email: contact.email,
					firstName: contact.firstName,
					lastName: contact.lastName,
				},
				nodeData: {
					to: nodeData.to || "{{contact.email}}",
					subject: nodeData.subject,
					from: nodeData.from,
					templateId: nodeData.templateId,
					html: nodeData.html,
					text: nodeData.text,
				},
				tags: [
					{ name: "automation", value: sanitizeTag(automation.id) },
					{ name: "enrollment", value: sanitizeTag(enrollment.id) },
					{ name: "step", value: sanitizeTag(claim.nodeId) },
				],
				idempotencyKey: automationSendIdempotencyKey(enrollment.id, claim.id),
			});
			emailLogId = result.emailLogId;
		} else if (node.type === "condition") {
			const condition = parseConditionData(node.data ?? {});
			const vars = await buildConditionVars({ contact, enrollment });
			conditionBranch = evaluateCondition(condition, vars) ? "yes" : "no";
		} else if (node.type !== "delay" && node.type !== "trigger") {
			// A delay already waited (the job's delay); a trigger has no work.
			await endRun(
				claim,
				{ status: "skipped", error: `Unknown node type: ${node.type}` },
				enrollmentId,
				"failed",
			);
			return;
		}
	} catch (error) {
		// The run shows `message`; the raw error only goes to the logs.
		const message =
			error instanceof StepError ? error.message : GENERIC_STEP_ERROR;
		const retryable = error instanceof StepError ? error.retryable : true;
		log.error({
			message: "Automation step failed",
			enrollmentId,
			stepRunId,
			nodeType: node.type,
			retryable,
			finalAttempt: params.finalAttempt ?? false,
			error: error instanceof Error ? error.message : String(error),
		});
		if (retryable && !params.finalAttempt) {
			// Back to pending so the retry can claim it again.
			await finishStep(db, claim, {
				status: "pending",
				error: `${message} Trying again shortly.`,
			});
			throw error;
		}
		await endRun(
			claim,
			{ status: "failed", error: message },
			enrollmentId,
			"failed",
		);
		return;
	}

	const next = resolveNextStep(graph, node, conditionBranch);

	// Finishing this step and creating the next one commit together, so a
	// crash can't leave a completed step with no successor and the run
	// `active` forever. Queueing happens after commit; if Redis is down the
	// sweeper finds the due pending row and queues it.
	const outcome = await db.transaction(async (tx) => {
		const owned = await finishStep(tx, claim, {
			status: "completed",
			emailLogId,
		});
		if (!owned) return { kind: "lost" as const };

		if (next.kind === "end") {
			await setEnrollmentStatus(tx, enrollmentId, "completed");
			return { kind: "ended" as const };
		}
		if (next.kind === "invalid") {
			log.warn({ message: next.reason, enrollmentId, stepRunId });
			await setEnrollmentStatus(tx, enrollmentId, "failed");
			return { kind: "ended" as const };
		}

		const [steps] = await tx
			.select({ n: count() })
			.from(schema.automationStepRun)
			.where(eq(schema.automationStepRun.enrollmentId, enrollmentId));
		if ((steps?.n ?? 0) >= MAX_STEPS_PER_ENROLLMENT) {
			log.error({
				message: "Enrollment hit the step cap — failing the run",
				enrollmentId,
				steps: steps?.n,
			});
			await setEnrollmentStatus(tx, enrollmentId, "failed");
			return { kind: "ended" as const };
		}

		// Only an active run moves on (a cancel may have landed meanwhile).
		const moved = await tx
			.update(schema.automationEnrollment)
			.set({ currentNodeId: next.node.id, updatedAt: new Date() })
			.where(
				and(
					eq(schema.automationEnrollment.id, enrollmentId),
					eq(schema.automationEnrollment.status, "active"),
				),
			)
			.returning({ id: schema.automationEnrollment.id });
		if (moved.length === 0) return { kind: "ended" as const };

		const [nextStep] = await tx
			.insert(schema.automationStepRun)
			.values({
				enrollmentId,
				organizationId,
				nodeId: next.node.id,
				nodeType: next.node.type,
				status: "pending",
				scheduledFor: new Date(Date.now() + next.delayMs),
			})
			.returning({ id: schema.automationStepRun.id });
		if (!nextStep) throw new Error("Failed to create next step run");
		return { kind: "next" as const, stepRunId: nextStep.id };
	});

	if (outcome.kind === "lost") {
		log.warn({
			message: "Step run was taken over by another worker — not advancing",
			stepRunId,
		});
		return;
	}
	if (outcome.kind !== "next" || next.kind !== "next") return;

	await deps
		.enqueue({
			enrollmentId,
			stepRunId: outcome.stepRunId,
			organizationId,
			delayMs: next.delayMs,
		})
		.catch((error: unknown) => {
			// Committed already; the sweeper re-queues it once due.
			log.error({
				message: "Couldn't queue next automation step — sweeper will retry",
				enrollmentId,
				stepRunId: outcome.stepRunId,
				error: error instanceof Error ? error.message : String(error),
			});
		});
}

type NextStep =
	| { kind: "end" }
	| { kind: "invalid"; reason: string }
	| { kind: "next"; node: GraphNode; delayMs: number };

/** Where the run goes after `node` (first edge, or the condition's branch). */
export function resolveNextStep(
	graph: AutomationGraph,
	node: GraphNode,
	branch: "yes" | "no" | undefined,
): NextStep {
	const nextNodeId =
		node.type === "condition" && branch
			? getBranchTarget(graph, node.id, branch)
			: getOutgoingTargets(graph, node.id)[0];
	if (!nextNodeId) return { kind: "end" };
	const nextNode = findNode(graph, nextNodeId);
	if (!nextNode) {
		return { kind: "invalid", reason: `Next step "${nextNodeId}" not found` };
	}
	if (nextNode.type !== "delay") {
		return { kind: "next", node: nextNode, delayMs: 0 };
	}
	try {
		// Rejects delays over the cap that an old published version may hold.
		const delayMs = delayToMs(parseDelayData(nextNode.data ?? {}));
		return { kind: "next", node: nextNode, delayMs };
	} catch (e) {
		return {
			kind: "invalid",
			reason: `Delay step "${nextNodeId}": ${e instanceof Error ? e.message : String(e)}`,
		};
	}
}

/**
 * `pending → running` as one conditional UPDATE. Returns null when the row is
 * missing, belongs to another enrollment, or someone else already has it.
 */
export async function claimStepRun(
	stepRunId: string,
	enrollmentId: string,
): Promise<StepClaim | null> {
	const startedAt = new Date();
	const [row] = await db
		.update(schema.automationStepRun)
		.set({ status: "running", startedAt, updatedAt: startedAt })
		.where(
			and(
				eq(schema.automationStepRun.id, stepRunId),
				eq(schema.automationStepRun.enrollmentId, enrollmentId),
				eq(schema.automationStepRun.status, "pending"),
			),
		)
		.returning({
			id: schema.automationStepRun.id,
			nodeId: schema.automationStepRun.nodeId,
		});
	return row ? { ...row, startedAt } : null;
}

/** Writes the outcome only while this claim still owns the row. */
async function finishStep(
	executor: Executor,
	claim: StepClaim,
	patch: {
		/** `pending`: it failed but will be retried. */
		status: "completed" | "skipped" | "failed" | "pending";
		error?: string;
		emailLogId?: string;
	},
): Promise<boolean> {
	const now = new Date();
	const rows = await executor
		.update(schema.automationStepRun)
		.set({
			status: patch.status,
			// Clears an earlier attempt's error once a retry succeeds.
			error: patch.error ?? null,
			emailLogId: patch.emailLogId,
			startedAt: patch.status === "pending" ? null : undefined,
			finishedAt: patch.status === "pending" ? null : now,
			updatedAt: now,
		})
		.where(
			and(
				eq(schema.automationStepRun.id, claim.id),
				eq(schema.automationStepRun.status, "running"),
				eq(schema.automationStepRun.startedAt, claim.startedAt),
			),
		)
		.returning({ id: schema.automationStepRun.id });
	return rows.length > 0;
}

/** Final step outcome and the run's end state, committed together. */
async function endRun(
	claim: StepClaim,
	step: { status: "skipped" | "failed"; error: string },
	enrollmentId: string,
	status: "completed" | "cancelled" | "failed",
): Promise<void> {
	await db.transaction(async (tx) => {
		if (await finishStep(tx, claim, step)) {
			await setEnrollmentStatus(tx, enrollmentId, status);
		}
	});
}

/** Ends an active run; a run already ended (e.g. cancelled) keeps its state. */
async function setEnrollmentStatus(
	executor: Executor,
	enrollmentId: string,
	status: "completed" | "cancelled" | "failed",
): Promise<void> {
	const now = new Date();
	await executor
		.update(schema.automationEnrollment)
		.set({
			status,
			completedAt: status === "completed" ? now : undefined,
			cancelledAt: status === "cancelled" ? now : undefined,
			updatedAt: now,
		})
		.where(
			and(
				eq(schema.automationEnrollment.id, enrollmentId),
				eq(schema.automationEnrollment.status, "active"),
			),
		);
}

/**
 * Safety net against a loop the graph checks missed: refuse the send once
 * this automation already mailed the contact MAX_SENDS_... times today.
 */
async function assertUnderSendCap(
	automationId: string,
	contactId: string,
): Promise<void> {
	const since = new Date(Date.now() - SEND_CAP_WINDOW_MS);
	const [row] = await db
		.select({ n: count() })
		.from(schema.automationStepRun)
		.innerJoin(
			schema.automationEnrollment,
			eq(schema.automationEnrollment.id, schema.automationStepRun.enrollmentId),
		)
		.where(
			and(
				eq(schema.automationEnrollment.automationId, automationId),
				eq(schema.automationEnrollment.contactId, contactId),
				eq(schema.automationStepRun.nodeType, "send_email"),
				eq(schema.automationStepRun.status, "completed"),
				gt(schema.automationStepRun.finishedAt, since),
			),
		);
	if ((row?.n ?? 0) >= MAX_SENDS_PER_CONTACT_PER_AUTOMATION) {
		throw new StepError(
			`This automation already sent this contact ${MAX_SENDS_PER_CONTACT_PER_AUTOMATION} emails in the last 24 hours, so this one was stopped.`,
			{ retryable: false },
		);
	}
}

async function buildConditionVars(params: {
	contact: typeof schema.contact.$inferSelect;
	enrollment: typeof schema.automationEnrollment.$inferSelect;
}): Promise<Record<string, string | null | undefined>> {
	const { contact, enrollment } = params;
	const vars: Record<string, string | null | undefined> = {
		email: contact.email,
		firstName: contact.firstName,
		lastName: contact.lastName,
		status: contact.status,
		"contact.email": contact.email,
		"contact.firstName": contact.firstName,
		"contact.lastName": contact.lastName,
		"contact.status": contact.status,
	};

	const context = enrollment.context ?? {};
	const properties = context.properties ?? {};
	for (const [key, value] of Object.entries(properties)) {
		if (value == null) continue;
		// `trigger.plan` is what the editor offers; `event.plan` is the legacy name.
		vars[`trigger.${key}`] = String(value);
		vars[`event.${key}`] = String(value);
	}

	const values = await db.query.contactPropertyValue.findMany({
		where: and(
			eq(schema.contactPropertyValue.contactId, contact.id),
			isNull(schema.contactPropertyValue.deletedAt),
		),
		with: {
			property: {
				columns: { propertyName: true },
			},
		},
	});
	for (const row of values) {
		const name = row.property?.propertyName;
		if (!name) continue;
		// `contact.plan` is what the editor offers; `property.plan` is the legacy
		// name. Built-in contact fields win over a same-named custom property.
		vars[`property.${name}`] = row.value;
		if (!(`contact.${name}` in vars)) vars[`contact.${name}`] = row.value;
	}

	return vars;
}

/** Tag values may only contain [a-zA-Z0-9_-]. Strip other chars. */
function sanitizeTag(value: string): string {
	return value.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 256);
}
