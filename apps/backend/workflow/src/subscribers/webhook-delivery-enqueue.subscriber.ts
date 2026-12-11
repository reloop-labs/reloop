import {
	canEnqueueDelivery,
	clampWebhookAttempts,
	firstAttemptDelayMs,
	isWebhookDeliveryId,
	WEBHOOK_DELIVERY_ENQUEUE_STREAM,
} from "@be/workflow/lib/webhook-delivery-enqueue";
import { enqueueWebhookDelivery } from "@be/workflow/queues/webhook-delivery.queue";
import { BusEvent, bus, type WebhookDeliveryEnqueuePayload } from "@reloop/bus";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WEBHOOK_DISPATCHER_QUEUE_GROUP } from "@reloop/webhook-delivery";
import { eq } from "drizzle-orm";
import { log } from "evlog";

/**
 * `webhook.delivery.enqueue`: another service (the webhook service's manual
 * replay, TS or Rust) inserted a `pending` delivery row and asks workflow,
 * which owns the BullMQ queue, to queue it.
 *
 * Anything that can publish on NATS can send this, so the payload is only a
 * pointer: the row decides what is sent and to which endpoint, and only a
 * never-attempted `pending` row of a live webhook is queued. The job id is
 * the delivery id, so a duplicate message (or the sweeper) is a no-op.
 *
 * Every message is handled once and never redelivered: a bad payload or
 * unknown id is logged and dropped. A row whose enqueue failed (Redis down)
 * is picked up by the pending delivery sweeper.
 */

export type EnqueueOutcome =
	| "queued"
	| "invalid_payload"
	| "not_found"
	| "not_enqueueable"
	| "enqueue_failed";

export function parseEnqueuePayload(
	raw: unknown,
): WebhookDeliveryEnqueuePayload | null {
	if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
		return null;
	}
	const { deliveryId, attempts } = raw as Record<string, unknown>;
	if (!isWebhookDeliveryId(deliveryId)) return null;
	if (typeof attempts !== "number" || !Number.isInteger(attempts)) return null;
	return { deliveryId, attempts: clampWebhookAttempts(attempts) };
}

export type EnqueueDeps = {
	enqueue: typeof enqueueWebhookDelivery;
	now?: () => Date;
};

export async function handleWebhookDeliveryEnqueue(
	raw: unknown,
	deps: EnqueueDeps = { enqueue: enqueueWebhookDelivery },
): Promise<EnqueueOutcome> {
	const payload = parseEnqueuePayload(raw);
	if (!payload) {
		// Not echoing the payload: it is attacker-controlled and unbounded.
		log.warn({ message: "Invalid webhook.delivery.enqueue payload — dropped" });
		return "invalid_payload";
	}

	const [row] = await db
		.select({
			status: schema.webhookDelivery.status,
			attemptNumber: schema.webhookDelivery.attemptNumber,
			maxAttempts: schema.webhookDelivery.maxAttempts,
			nextRetryAt: schema.webhookDelivery.nextRetryAt,
			webhookDeletedAt: schema.webhook.deletedAt,
		})
		.from(schema.webhookDelivery)
		.innerJoin(
			schema.webhook,
			eq(schema.webhook.id, schema.webhookDelivery.webhookId),
		)
		.where(eq(schema.webhookDelivery.id, payload.deliveryId))
		.limit(1);

	if (!row) {
		log.warn({
			message: "webhook.delivery.enqueue for unknown delivery — dropped",
			deliveryId: payload.deliveryId,
		});
		return "not_found";
	}

	if (!canEnqueueDelivery(row)) {
		log.warn({
			message:
				"webhook.delivery.enqueue for a delivery that isn't a new pending one — dropped",
			deliveryId: payload.deliveryId,
			deliveryStatus: row.status,
			attemptNumber: row.attemptNumber,
			webhookDeleted: row.webhookDeletedAt !== null,
		});
		return "not_enqueueable";
	}

	// The row's own limit wins; the message can only lower it.
	const attempts = Math.min(
		payload.attempts,
		clampWebhookAttempts(row.maxAttempts),
	);
	const now = deps.now?.() ?? new Date();
	try {
		await deps.enqueue(payload.deliveryId, {
			attempts,
			delayMs: firstAttemptDelayMs(row.nextRetryAt, now),
		});
	} catch (error) {
		log.error({
			message: "Couldn't queue webhook delivery; the sweeper will retry",
			deliveryId: payload.deliveryId,
			error: error instanceof Error ? error.message : String(error),
		});
		return "enqueue_failed";
	}
	log.info({
		message: "Queued webhook delivery from bus",
		deliveryId: payload.deliveryId,
		attempts,
	});
	return "queued";
}

/**
 * Declares the JetStream stream (dedup on `Nats-Msg-Id`) and subscribes in
 * the dispatcher queue group so one replica handles each message. A stream
 * failure is logged, not fatal: the subscription works on core NATS.
 */
export async function initWebhookDeliveryEnqueueSubscriber(): Promise<void> {
	try {
		await bus.ensureStream(WEBHOOK_DELIVERY_ENQUEUE_STREAM, [
			BusEvent.WEBHOOK_DELIVERY_ENQUEUE,
		]);
	} catch (error) {
		log.error({
			message: "Couldn't ensure the webhook delivery enqueue stream",
			stream: WEBHOOK_DELIVERY_ENQUEUE_STREAM,
			error: error instanceof Error ? error.message : String(error),
		});
	}
	await bus.subscribe(
		BusEvent.WEBHOOK_DELIVERY_ENQUEUE,
		async (payload) => {
			await handleWebhookDeliveryEnqueue(payload);
		},
		{ queue: WEBHOOK_DISPATCHER_QUEUE_GROUP },
	);
}
