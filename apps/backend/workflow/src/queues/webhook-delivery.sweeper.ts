import { clampWebhookAttempts } from "@be/workflow/lib/webhook-delivery-enqueue";
import {
	enqueueWebhookDelivery,
	webhookDeliveryJobExists,
} from "@be/workflow/queues/webhook-delivery.queue";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, asc, eq, gt, isNull, lt, lte, or } from "drizzle-orm";
import { log } from "evlog";

/** Rows checked per pass; the next pass picks up the rest. */
export const WEBHOOK_SWEEP_BATCH = 200;
const SWEEP_INTERVAL_MS = 60_000;
/** Younger rows are still on their way through the bus. */
export const WEBHOOK_SWEEP_MIN_AGE_MS = 2 * 60_000;
/**
 * Older rows are left alone so a first run (or a long outage) doesn't fire
 * days-old events at customers. Matches the enqueue stream's max age.
 */
export const WEBHOOK_SWEEP_MAX_AGE_MS = 24 * 60 * 60_000;

export type WebhookSweepResult = {
	checked: number;
	queued: number;
	/**
	 * Where the next pass continues when this one filled its batch, so rows
	 * that still have a job (a backed-up queue) can't starve newer ones.
	 */
	cursor: Date | null;
};

export type WebhookSweepDeps = {
	enqueue: typeof enqueueWebhookDelivery;
	jobExists: (deliveryId: string) => Promise<boolean>;
	now?: Date;
	/** Only rows created after this (the previous pass's `cursor`). */
	after?: Date | null;
	/** Tests only: limit the pass to one organization's rows. */
	organizationId?: string;
};

/**
 * A delivery row is inserted first and queued second (by the dispatcher, or
 * via `webhook.delivery.enqueue` for a manual replay), so a crash, Redis
 * outage or lost bus message in between leaves a `pending` row nobody will
 * ever attempt. This pass queues never-attempted `pending` rows of live
 * webhooks that are 2 min to 24 h old, are due (not held back for the
 * endpoint's rate limit) and have no BullMQ job.
 *
 * Safe on every instance at once: the job id is the delivery id, so a second
 * add for the same row is a no-op.
 */
export async function sweepPendingWebhookDeliveries(
	deps: WebhookSweepDeps = {
		enqueue: enqueueWebhookDelivery,
		jobExists: webhookDeliveryJobExists,
	},
): Promise<WebhookSweepResult> {
	const now = deps.now ?? new Date();
	const createdBefore = new Date(now.getTime() - WEBHOOK_SWEEP_MIN_AGE_MS);
	const oldest = now.getTime() - WEBHOOK_SWEEP_MAX_AGE_MS;
	const createdAfter = new Date(Math.max(oldest, deps.after?.getTime() ?? 0));

	const rows = await db
		.select({
			id: schema.webhookDelivery.id,
			maxAttempts: schema.webhookDelivery.maxAttempts,
			createdAt: schema.webhookDelivery.createdAt,
		})
		.from(schema.webhookDelivery)
		.innerJoin(
			schema.webhook,
			eq(schema.webhook.id, schema.webhookDelivery.webhookId),
		)
		.where(
			and(
				eq(schema.webhookDelivery.status, "pending"),
				eq(schema.webhookDelivery.attemptNumber, 0),
				lt(schema.webhookDelivery.createdAt, createdBefore),
				gt(schema.webhookDelivery.createdAt, createdAfter),
				or(
					isNull(schema.webhookDelivery.nextRetryAt),
					lte(schema.webhookDelivery.nextRetryAt, now),
				),
				isNull(schema.webhook.deletedAt),
				deps.organizationId
					? eq(schema.webhook.organizationId, deps.organizationId)
					: undefined,
			),
		)
		.orderBy(asc(schema.webhookDelivery.createdAt))
		.limit(WEBHOOK_SWEEP_BATCH);

	let queued = 0;
	let stalled = false;
	for (const row of rows) {
		try {
			if (await deps.jobExists(row.id)) continue;
			await deps.enqueue(row.id, {
				attempts: clampWebhookAttempts(row.maxAttempts),
				delayMs: 0,
			});
			queued += 1;
		} catch (error) {
			log.error({
				message: "Sweeper couldn't queue webhook delivery",
				deliveryId: row.id,
				error: error instanceof Error ? error.message : String(error),
			});
			// Redis is likely down; the next pass tries again from the start.
			stalled = true;
			break;
		}
	}

	if (queued > 0) {
		log.info({
			message: "Webhook delivery sweep",
			checked: rows.length,
			queued,
		});
	}
	const last = rows.at(-1);
	const cursor =
		!stalled && rows.length === WEBHOOK_SWEEP_BATCH && last
			? last.createdAt
			: null;
	return { checked: rows.length, queued, cursor };
}

/** Runs the sweep every minute; never overlaps itself. */
export function startWebhookDeliverySweeper(): () => void {
	let running = false;
	let after: Date | null = null;
	const timer = setInterval(async () => {
		if (running) return;
		running = true;
		try {
			const result = await sweepPendingWebhookDeliveries({
				enqueue: enqueueWebhookDelivery,
				jobExists: webhookDeliveryJobExists,
				after,
			});
			after = result.cursor;
		} catch (error) {
			log.error({
				message: "Webhook delivery sweep failed",
				error: error instanceof Error ? error.message : String(error),
			});
		} finally {
			running = false;
		}
	}, SWEEP_INTERVAL_MS);
	return () => clearInterval(timer);
}
