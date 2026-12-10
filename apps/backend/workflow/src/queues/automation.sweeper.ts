import {
	DUE_STEP_GRACE_MS,
	STALE_RUNNING_STEP_MS,
} from "@be/workflow/lib/automation/limits";
import { enqueueAutomationStep } from "@be/workflow/queues/automation.queue";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, asc, eq, inArray, lt, lte } from "drizzle-orm";
import { log } from "evlog";

/** Rows handled per pass; the next pass picks up the rest. */
const SWEEP_BATCH = 500;
const SWEEP_INTERVAL_MS = 60_000;

export type SweepResult = { reset: number; queued: number };

/**
 * Postgres is the source of truth for what still has to run; BullMQ only
 * holds the timers. This pass repairs the two ways they drift apart:
 *
 * 1. A step left `running` by a worker that died mid-step goes back to
 *    `pending`. Re-running it is safe: the claim admits one executor and the
 *    mail Idempotency-Key replays a send that already went out.
 * 2. A due `pending` step is (re)queued. The job id is per step run, so a
 *    step whose job is still waiting or delayed is left alone; one whose job
 *    was lost (Redis outage, enqueue failed after commit) gets a new job.
 *
 * Safe to run on every instance at once: both halves are idempotent.
 */
export async function sweepAutomationSteps(
	deps: {
		enqueue: typeof enqueueAutomationStep;
		now?: Date;
		/** Tests only: limit the pass to one organization's rows. */
		organizationId?: string;
	} = { enqueue: enqueueAutomationStep },
): Promise<SweepResult> {
	const now = deps.now ?? new Date();
	const staleBefore = new Date(now.getTime() - STALE_RUNNING_STEP_MS);
	const dueBefore = new Date(now.getTime() - DUE_STEP_GRACE_MS);
	const inOrg = deps.organizationId
		? eq(schema.automationStepRun.organizationId, deps.organizationId)
		: undefined;

	const stale = await db
		.select({ id: schema.automationStepRun.id })
		.from(schema.automationStepRun)
		.where(
			and(
				eq(schema.automationStepRun.status, "running"),
				lt(schema.automationStepRun.startedAt, staleBefore),
				inOrg,
			),
		)
		.limit(SWEEP_BATCH);
	let reset = 0;
	if (stale.length > 0) {
		// Re-checked in the UPDATE so a step that just finished isn't reopened.
		const rows = await db
			.update(schema.automationStepRun)
			.set({
				status: "pending",
				startedAt: null,
				error: "The worker running this step stopped. Trying again.",
				updatedAt: now,
			})
			.where(
				and(
					inArray(
						schema.automationStepRun.id,
						stale.map((r) => r.id),
					),
					eq(schema.automationStepRun.status, "running"),
					lt(schema.automationStepRun.startedAt, staleBefore),
				),
			)
			.returning({ id: schema.automationStepRun.id });
		reset = rows.length;
	}

	// Only steps of active runs; anything else would just skip itself.
	const due = await db
		.select({
			stepRunId: schema.automationStepRun.id,
			enrollmentId: schema.automationStepRun.enrollmentId,
			organizationId: schema.automationStepRun.organizationId,
		})
		.from(schema.automationStepRun)
		.innerJoin(
			schema.automationEnrollment,
			eq(schema.automationEnrollment.id, schema.automationStepRun.enrollmentId),
		)
		.where(
			and(
				eq(schema.automationStepRun.status, "pending"),
				lte(schema.automationStepRun.scheduledFor, dueBefore),
				eq(schema.automationEnrollment.status, "active"),
				inOrg,
			),
		)
		.orderBy(asc(schema.automationStepRun.scheduledFor))
		.limit(SWEEP_BATCH);

	let queued = 0;
	for (const row of due) {
		try {
			await deps.enqueue({ ...row, delayMs: 0 });
			queued += 1;
		} catch (error) {
			log.error({
				message: "Sweeper couldn't queue automation step",
				stepRunId: row.stepRunId,
				error: error instanceof Error ? error.message : String(error),
			});
			// Redis is likely down; the next pass tries again.
			break;
		}
	}

	if (reset > 0 || queued > 0) {
		log.info({ message: "Automation sweep", reset, queued });
	}
	return { reset, queued };
}

/** Runs the sweep on an interval; never overlaps itself. */
export function startAutomationSweeper(): () => void {
	let running = false;
	const timer = setInterval(async () => {
		if (running) return;
		running = true;
		try {
			await sweepAutomationSteps();
		} catch (error) {
			log.error({
				message: "Automation sweep failed",
				error: error instanceof Error ? error.message : String(error),
			});
		} finally {
			running = false;
		}
	}, SWEEP_INTERVAL_MS);
	return () => clearInterval(timer);
}
