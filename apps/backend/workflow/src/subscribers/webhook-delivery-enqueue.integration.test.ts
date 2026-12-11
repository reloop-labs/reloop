/**
 * `webhook.delivery.enqueue` and the pending delivery sweeper. Payload checks
 * always run; the row checks run against the local Postgres and are skipped
 * without one. Nothing here touches BullMQ: enqueue is a recording stub.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
	canEnqueueDelivery,
	clampWebhookAttempts,
	firstAttemptDelayMs,
} from "@be/workflow/lib/webhook-delivery-enqueue";
import {
	sweepPendingWebhookDeliveries,
	WEBHOOK_SWEEP_MAX_AGE_MS,
	WEBHOOK_SWEEP_MIN_AGE_MS,
} from "@be/workflow/queues/webhook-delivery.sweeper";
import {
	handleWebhookDeliveryEnqueue,
	parseEnqueuePayload,
} from "@be/workflow/subscribers/webhook-delivery-enqueue.subscriber";
import {
	createOrgFixture,
	databaseAvailable,
	type OrgFixture,
} from "@be/workflow/test-support/db-fixture";
import { createId } from "@paralleldrive/cuid2";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";

type Enqueued = {
	deliveryId: string;
	options?: { attempts?: number; delayMs?: number };
};

function recorder(): {
	calls: Enqueued[];
	enqueue: (
		deliveryId: string,
		options?: { attempts?: number; delayMs?: number },
	) => Promise<never>;
} {
	const calls: Enqueued[] = [];
	return {
		calls,
		// The real function returns a Job; nothing reads it.
		enqueue: async (deliveryId, options) => {
			calls.push({ deliveryId, options });
			return undefined as never;
		},
	};
}

describe("webhook.delivery.enqueue payload", () => {
	const id = `whde_${createId()}`;

	test("accepts a delivery id and integer attempts, clamped to 1..7", () => {
		expect(parseEnqueuePayload({ deliveryId: id, attempts: 3 })).toEqual({
			deliveryId: id,
			attempts: 3,
		});
		expect(
			parseEnqueuePayload({ deliveryId: id, attempts: 99 })?.attempts,
		).toBe(7);
		expect(parseEnqueuePayload({ deliveryId: id, attempts: 0 })?.attempts).toBe(
			1,
		);
		expect(
			parseEnqueuePayload({ deliveryId: id, attempts: -5 })?.attempts,
		).toBe(1);
	});

	test("rejects anything that isn't a delivery id and integer attempts", () => {
		for (const raw of [
			null,
			undefined,
			"whde_abc",
			[],
			{},
			{ deliveryId: id },
			{ deliveryId: id, attempts: "3" },
			{ deliveryId: id, attempts: 1.5 },
			{ deliveryId: id, attempts: Number.NaN },
			{ deliveryId: id, attempts: Number.POSITIVE_INFINITY },
			{ deliveryId: "wh_abc", attempts: 3 },
			{ deliveryId: "whde_", attempts: 3 },
			{ deliveryId: "whde_ABC", attempts: 3 },
			{ deliveryId: "whde_a/../b", attempts: 3 },
			{ deliveryId: `whde_${"a".repeat(65)}`, attempts: 3 },
			{ deliveryId: 42, attempts: 3 },
		]) {
			expect(parseEnqueuePayload(raw)).toBeNull();
		}
	});

	test("only never-attempted pending rows of live webhooks are enqueueable", () => {
		const base = {
			status: "pending" as const,
			attemptNumber: 0,
			webhookDeletedAt: null,
		};
		expect(canEnqueueDelivery(base)).toBe(true);
		for (const status of ["success", "failed", "retrying"] as const) {
			expect(canEnqueueDelivery({ ...base, status })).toBe(false);
		}
		expect(canEnqueueDelivery({ ...base, attemptNumber: 1 })).toBe(false);
		expect(canEnqueueDelivery({ ...base, webhookDeletedAt: new Date() })).toBe(
			false,
		);
	});

	test("clamps attempts and keeps the rate-limit hold", () => {
		expect(clampWebhookAttempts(Number.NaN)).toBe(7);
		expect(clampWebhookAttempts(4.9)).toBe(4);
		const now = new Date("2026-01-01T00:00:00Z");
		expect(firstAttemptDelayMs(null, now)).toBe(0);
		expect(firstAttemptDelayMs(new Date(now.getTime() - 1000), now)).toBe(0);
		expect(firstAttemptDelayMs(new Date(now.getTime() + 5000), now)).toBe(5000);
	});
});

const dbUp = await databaseAvailable();

describe.skipIf(!dbUp)("webhook delivery enqueue + sweeper (Postgres)", () => {
	let org: OrgFixture;
	let webhookId: string;
	let deletedWebhookId: string;

	async function insertDelivery(
		values: Partial<typeof schema.webhookDelivery.$inferInsert> = {},
	): Promise<string> {
		const id = `whde_${createId()}`;
		await db.insert(schema.webhookDelivery).values({
			id,
			webhookId,
			eventType: "email.sent",
			eventData: {},
			requestUrl: "https://example.test/hook",
			status: "pending",
			attemptNumber: 0,
			maxAttempts: 5,
			...values,
		});
		return id;
	}

	beforeAll(async () => {
		org = await createOrgFixture();
		const [hook, deleted] = await db
			.insert(schema.webhook)
			.values([
				{
					name: "hook",
					url: "https://example.test/hook",
					secret: "enc:v1:unused",
					organizationId: org.organizationId,
					userId: org.userId,
				},
				{
					name: "deleted",
					url: "https://example.test/deleted",
					secret: "enc:v1:unused",
					organizationId: org.organizationId,
					userId: org.userId,
					deletedAt: new Date(),
				},
			])
			.returning();
		webhookId = hook?.id as string;
		deletedWebhookId = deleted?.id as string;
	});
	afterAll(async () => {
		await org?.cleanup();
	});

	test("queues a new pending delivery with the row's attempt limit", async () => {
		const id = await insertDelivery();
		const r = recorder();
		expect(
			await handleWebhookDeliveryEnqueue(
				{ deliveryId: id, attempts: 7 },
				{ enqueue: r.enqueue },
			),
		).toBe("queued");
		// The message asked for 7; the row allows 5.
		expect(r.calls).toEqual([
			{ deliveryId: id, options: { attempts: 5, delayMs: 0 } },
		]);

		const lower = recorder();
		await handleWebhookDeliveryEnqueue(
			{ deliveryId: id, attempts: 2 },
			{ enqueue: lower.enqueue },
		);
		expect(lower.calls[0]?.options?.attempts).toBe(2);
	});

	test("keeps a rate-limit hold on the row", async () => {
		const now = new Date();
		const id = await insertDelivery({
			nextRetryAt: new Date(now.getTime() + 30_000),
		});
		const r = recorder();
		await handleWebhookDeliveryEnqueue(
			{ deliveryId: id, attempts: 5 },
			{ enqueue: r.enqueue, now: () => now },
		);
		expect(r.calls[0]?.options?.delayMs).toBe(30_000);
	});

	test("drops invalid, unknown, finished, attempted and deleted-webhook ids", async () => {
		const success = await insertDelivery({ status: "success" });
		const failed = await insertDelivery({ status: "failed" });
		const retrying = await insertDelivery({
			status: "retrying",
			attemptNumber: 2,
		});
		const attempted = await insertDelivery({ attemptNumber: 1 });
		const onDeleted = await insertDelivery({ webhookId: deletedWebhookId });
		const r = recorder();
		const deps = { enqueue: r.enqueue };

		expect(await handleWebhookDeliveryEnqueue({ nope: 1 }, deps)).toBe(
			"invalid_payload",
		);
		expect(
			await handleWebhookDeliveryEnqueue(
				{ deliveryId: `whde_${createId()}`, attempts: 3 },
				deps,
			),
		).toBe("not_found");
		for (const deliveryId of [
			success,
			failed,
			retrying,
			attempted,
			onDeleted,
		]) {
			expect(
				await handleWebhookDeliveryEnqueue({ deliveryId, attempts: 3 }, deps),
			).toBe("not_enqueueable");
		}
		expect(r.calls).toHaveLength(0);
	});

	test("a failing enqueue is reported, not thrown", async () => {
		const id = await insertDelivery();
		expect(
			await handleWebhookDeliveryEnqueue(
				{ deliveryId: id, attempts: 3 },
				{
					enqueue: async () => {
						throw new Error("redis down");
					},
				},
			),
		).toBe("enqueue_failed");
	});

	test("the sweeper queues only lost, due, never-attempted pending rows", async () => {
		const now = new Date();
		const ago = (ms: number) => new Date(now.getTime() - ms);
		const old = ago(WEBHOOK_SWEEP_MIN_AGE_MS + 60_000);

		const lost = await insertDelivery({ createdAt: old, maxAttempts: 99 });
		const hasJob = await insertDelivery({ createdAt: old });
		const tooNew = await insertDelivery({ createdAt: ago(30_000) });
		const tooOld = await insertDelivery({
			createdAt: ago(WEBHOOK_SWEEP_MAX_AGE_MS + 60_000),
		});
		const held = await insertDelivery({
			createdAt: old,
			nextRetryAt: new Date(now.getTime() + 60_000),
		});
		const heldDue = await insertDelivery({
			createdAt: old,
			nextRetryAt: ago(1_000),
		});
		await insertDelivery({ createdAt: old, status: "success" });
		await insertDelivery({
			createdAt: old,
			status: "retrying",
			attemptNumber: 1,
		});
		await insertDelivery({ createdAt: old, attemptNumber: 1 });
		await insertDelivery({ createdAt: old, webhookId: deletedWebhookId });

		const r = recorder();
		const checkedJobs: string[] = [];
		const result = await sweepPendingWebhookDeliveries({
			enqueue: r.enqueue,
			jobExists: async (id) => {
				checkedJobs.push(id);
				return id === hasJob;
			},
			now,
			organizationId: org.organizationId,
		});

		const queued = r.calls.map((c) => c.deliveryId).sort();
		expect(queued).toEqual([heldDue, lost].sort());
		expect(checkedJobs.sort()).toEqual([hasJob, heldDue, lost].sort());
		expect(queued).not.toContain(tooNew);
		expect(queued).not.toContain(tooOld);
		expect(queued).not.toContain(held);
		// Attempts clamped to 7 even when the row says more.
		expect(r.calls.find((c) => c.deliveryId === lost)?.options).toEqual({
			attempts: 7,
			delayMs: 0,
		});
		expect(result.queued).toBe(2);
		expect(result.cursor).toBeNull();

		// A cursor past every row finds nothing.
		const after = recorder();
		const resumed = await sweepPendingWebhookDeliveries({
			enqueue: after.enqueue,
			jobExists: async () => false,
			now,
			after: new Date(now.getTime() - WEBHOOK_SWEEP_MIN_AGE_MS),
			organizationId: org.organizationId,
		});
		expect(resumed.checked).toBe(0);
	});

	test("the sweeper stops at the first enqueue failure", async () => {
		const now = new Date();
		const old = new Date(now.getTime() - WEBHOOK_SWEEP_MIN_AGE_MS - 60_000);
		// Its own org so earlier tests' rows don't count.
		const solo = await createOrgFixture();
		try {
			const [hook] = await db
				.insert(schema.webhook)
				.values({
					name: "solo",
					url: "https://example.test/solo",
					secret: "enc:v1:unused",
					organizationId: solo.organizationId,
					userId: solo.userId,
				})
				.returning();
			for (let i = 0; i < 3; i++) {
				await insertDelivery({ createdAt: old, webhookId: hook?.id as string });
			}
			let calls = 0;
			const result = await sweepPendingWebhookDeliveries({
				enqueue: async () => {
					calls += 1;
					throw new Error("redis down");
				},
				jobExists: async () => false,
				now,
				organizationId: solo.organizationId,
			});
			expect(calls).toBe(1);
			expect(result).toEqual({ checked: 3, queued: 0, cursor: null });
		} finally {
			await solo.cleanup();
		}
	});
});
