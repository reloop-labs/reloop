import { createId } from "@paralleldrive/cuid2";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { resolveWebhookMaxAttempts } from "@reloop/webhook-delivery";
import { eq } from "drizzle-orm";
import { createError, log } from "evlog";

/**
 * Manual replay: creates a *new* delivery row (audit-friendly) and asks
 * workflow, which owns the delivery queue, to queue it. Does not mutate the
 * original delivery's status history.
 */
export async function retryWebhookDeliveryController({
	deliveryId,
	organizationId,
}: {
	deliveryId: string;
	organizationId: string;
}): Promise<{ success: boolean; message: string; newDeliveryId: string }> {
	const delivery = await db.query.webhookDelivery.findFirst({
		where: eq(schema.webhookDelivery.id, deliveryId),
		with: {
			webhook: true,
		},
	});

	// A soft-deleted webhook must not keep receiving replays.
	if (
		!delivery ||
		delivery.webhook.organizationId !== organizationId ||
		delivery.webhook.deletedAt !== null
	) {
		throw createError({
			status: 404,
			message: "Webhook delivery not found",
			why: `No webhook delivery with ID "${deliveryId}" exists for your organization.`,
			fix: "Verify the delivery ID and ensure it belongs to your active organization.",
		});
	}

	if (
		delivery.webhook.status === "disabled" ||
		delivery.webhook.status === "failed" ||
		delivery.webhook.status === "paused"
	) {
		throw createError({
			status: 400,
			message: "Webhook is not active",
			why: `Cannot replay delivery because the webhook is currently "${delivery.webhook.status}".`,
			fix: "Enable the webhook first before replaying delivery.",
		});
	}

	const newDeliveryId = `whde_${createId()}`;
	const maxAttempts = resolveWebhookMaxAttempts(delivery.webhook.maxRetries);

	await db.insert(schema.webhookDelivery).values({
		id: newDeliveryId,
		webhookId: delivery.webhookId,
		webhookEventId: delivery.webhookEventId,
		replayOfDeliveryId: delivery.id,
		eventType: delivery.eventType,
		eventData: delivery.eventData,
		status: "pending",
		requestUrl: delivery.webhook.url,
		attemptNumber: 0,
		maxAttempts,
	});

	// Same contract as the Rust webhook service. If NATS is down the row
	// stays pending and workflow's sweeper queues it within a few minutes,
	// so the replay is still accepted.
	try {
		await bus.publish(
			BusEvent.WEBHOOK_DELIVERY_ENQUEUE,
			{ deliveryId: newDeliveryId, attempts: maxAttempts },
			{ msgId: newDeliveryId },
		);
	} catch (error) {
		log.warn({
			message:
				"Couldn't publish webhook.delivery.enqueue; sweeper will queue it",
			deliveryId: newDeliveryId,
			error: error instanceof Error ? error.message : String(error),
		});
	}

	return {
		success: true,
		message: "Webhook delivery replay initiated",
		newDeliveryId,
	};
}
