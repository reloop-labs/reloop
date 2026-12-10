/**
 * Automation engine against the local Postgres: claim, transactional advance,
 * enqueue-after-commit, sweeper recovery and the runaway caps. Skipped when
 * no database is reachable.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { enrollContactInAutomation } from "@be/workflow/handlers/automation/enroll";
import {
	type ExecuteStepDeps,
	executeAutomationStep,
} from "@be/workflow/handlers/automation/execute-step";
import {
	automationSendIdempotencyKey,
	MAX_SENDS_PER_CONTACT_PER_AUTOMATION,
	MAX_STEPS_PER_ENROLLMENT,
	STALE_RUNNING_STEP_MS,
} from "@be/workflow/lib/automation/limits";
import { sweepAutomationSteps } from "@be/workflow/queues/automation.sweeper";
import {
	createAutomationFixture,
	createOrgFixture,
	createRunFixture,
	databaseAvailable,
	type OrgFixture,
} from "@be/workflow/test-support/db-fixture";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { eq } from "drizzle-orm";

const dbUp = await databaseAvailable();

type Enqueued = { stepRunId: string; delayMs?: number };

function fakeDeps(opts: { sendDelayMs?: number; enqueueFails?: boolean } = {}) {
	const sends: { idempotencyKey: string }[] = [];
	const enqueued: Enqueued[] = [];
	const deps: ExecuteStepDeps = {
		sendEmail: async (params) => {
			sends.push({ idempotencyKey: params.idempotencyKey });
			if (opts.sendDelayMs) await Bun.sleep(opts.sendDelayMs);
			return {};
		},
		enqueue: async (params) => {
			if (opts.enqueueFails) throw new Error("redis down");
			enqueued.push(params);
		},
	};
	return { deps, sends, enqueued };
}

const stepsOf = (enrollmentId: string) =>
	db.query.automationStepRun.findMany({
		where: eq(schema.automationStepRun.enrollmentId, enrollmentId),
	});
const enrollmentOf = (id: string) =>
	db.query.automationEnrollment.findFirst({
		where: eq(schema.automationEnrollment.id, id),
	});

describe.skipIf(!dbUp)("automation engine (Postgres)", () => {
	let org: OrgFixture;
	beforeAll(async () => {
		org = await createOrgFixture();
	});
	afterAll(async () => {
		await org?.cleanup();
	});

	test("two executors racing on one step send the email once", async () => {
		const auto = await createAutomationFixture(org);
		const run = await createRunFixture(org, auto);
		const { deps, sends } = fakeDeps({ sendDelayMs: 50 });
		const params = { ...run, organizationId: org.organizationId };

		await Promise.all([
			executeAutomationStep(params, deps),
			executeAutomationStep(params, deps),
		]);

		expect(sends).toHaveLength(1);
		expect(sends[0]?.idempotencyKey).toBe(
			automationSendIdempotencyKey(run.enrollmentId, run.stepRunId),
		);
		const steps = await stepsOf(run.enrollmentId);
		// The send step plus exactly one successor.
		expect(steps).toHaveLength(2);
	});

	test("a lost enqueue after commit leaves a pending step the sweeper re-queues", async () => {
		const auto = await createAutomationFixture(org);
		const run = await createRunFixture(org, auto);
		const failing = fakeDeps({ enqueueFails: true });

		// Doesn't throw: the next step is committed, only the timer is lost.
		await executeAutomationStep(
			{ ...run, organizationId: org.organizationId },
			failing.deps,
		);
		const steps = await stepsOf(run.enrollmentId);
		const next = steps.find((s) => s.nodeId === "wait");
		expect(next?.status).toBe("pending");
		expect((await enrollmentOf(run.enrollmentId))?.status).toBe("active");

		// Once due (the delay is 1 day), the sweeper queues it.
		const enqueued: Enqueued[] = [];
		await sweepAutomationSteps({
			enqueue: async (p) => {
				enqueued.push(p);
			},
			now: new Date(Date.now() + 2 * 86_400_000),
			organizationId: org.organizationId,
		});
		expect(enqueued.some((e) => e.stepRunId === next?.id)).toBe(true);
	});

	test("the sweeper reopens a step orphaned in running", async () => {
		const auto = await createAutomationFixture(org);
		const run = await createRunFixture(org, auto);
		await db
			.update(schema.automationStepRun)
			.set({
				status: "running",
				startedAt: new Date(Date.now() - STALE_RUNNING_STEP_MS - 60_000),
			})
			.where(eq(schema.automationStepRun.id, run.stepRunId));

		const enqueued: Enqueued[] = [];
		const result = await sweepAutomationSteps({
			enqueue: async (p) => {
				enqueued.push(p);
			},
			now: new Date(Date.now() + 5 * 60_000),
			organizationId: org.organizationId,
		});
		expect(result.reset).toBeGreaterThanOrEqual(1);
		expect(enqueued.some((e) => e.stepRunId === run.stepRunId)).toBe(true);

		// And it runs to completion afterwards.
		const { deps, sends } = fakeDeps();
		await executeAutomationStep(
			{ ...run, organizationId: org.organizationId },
			deps,
		);
		expect(sends).toHaveLength(1);
	});

	test("enrollment survives a Redis outage: run and first step commit together", async () => {
		const auto = await createAutomationFixture(org);
		const outcome = await enrollContactInAutomation(
			{
				automation: auto.automation,
				contactId: auto.contactId,
				organizationId: org.organizationId,
			},
			{
				enqueue: async () => {
					throw new Error("redis down");
				},
			},
		);
		expect(outcome.status).toBe("enrolled");
		if (outcome.status !== "enrolled") return;
		const steps = await stepsOf(outcome.enrollmentId);
		expect(steps.map((s) => s.status)).toEqual(["pending"]);
	});

	test("a looping published graph stops at the per-run step cap", async () => {
		// Built directly in the DB: validation refuses this graph now, but a
		// version published before the fix may still hold one.
		const loop = {
			nodes: [
				{ id: "trigger", type: "trigger", position: { x: 0, y: 0 }, data: {} },
				{
					id: "a",
					type: "delay",
					position: { x: 0, y: 0 },
					data: { amount: 0, unit: "minutes" },
				},
				{
					id: "b",
					type: "delay",
					position: { x: 0, y: 0 },
					data: { amount: 0, unit: "minutes" },
				},
			],
			edges: [
				{ id: "e0", source: "trigger", target: "a" },
				{ id: "e1", source: "a", target: "b" },
				{ id: "e2", source: "b", target: "a" },
			],
		};
		const auto = await createAutomationFixture(org, loop);
		const run = await createRunFixture(org, auto, "a", "delay");
		await db.insert(schema.automationStepRun).values(
			Array.from({ length: MAX_STEPS_PER_ENROLLMENT - 1 }, () => ({
				enrollmentId: run.enrollmentId,
				organizationId: org.organizationId,
				nodeId: "b",
				nodeType: "delay",
				status: "completed" as const,
			})),
		);

		const { deps, enqueued } = fakeDeps();
		await executeAutomationStep(
			{ ...run, organizationId: org.organizationId },
			deps,
		);
		expect(enqueued).toHaveLength(0);
		expect((await enrollmentOf(run.enrollmentId))?.status).toBe("failed");
		expect(await stepsOf(run.enrollmentId)).toHaveLength(
			MAX_STEPS_PER_ENROLLMENT,
		);
	});

	test("stops mailing a contact past the per-automation daily cap", async () => {
		const auto = await createAutomationFixture(org, undefined, "parallel");
		const run = await createRunFixture(org, auto);
		await db.insert(schema.automationStepRun).values(
			Array.from({ length: MAX_SENDS_PER_CONTACT_PER_AUTOMATION }, () => ({
				enrollmentId: run.enrollmentId,
				organizationId: org.organizationId,
				nodeId: "send-1",
				nodeType: "send_email",
				status: "completed" as const,
				finishedAt: new Date(),
			})),
		);

		const { deps, sends } = fakeDeps();
		await executeAutomationStep(
			{ ...run, organizationId: org.organizationId },
			deps,
		);
		expect(sends).toHaveLength(0);
		expect((await enrollmentOf(run.enrollmentId))?.status).toBe("failed");
	});
});
