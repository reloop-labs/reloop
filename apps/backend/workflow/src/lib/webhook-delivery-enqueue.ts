import { WEBHOOK_MAX_ATTEMPTS } from "@reloop/webhook-delivery";

/**
 * Shared by the `webhook.delivery.enqueue` subscriber and the pending
 * delivery sweeper: both queue a `webhook_delivery` row that some other
 * process inserted but may never have queued.
 */

/** JetStream stream over the enqueue subject (dedup on `Nats-Msg-Id`). */
export const WEBHOOK_DELIVERY_ENQUEUE_STREAM = "webhook-delivery-enqueue";

/** `whde_` + a cuid2. Anything else can't be a delivery id. */
const DELIVERY_ID = /^whde_[a-z0-9]{1,64}$/;

export function isWebhookDeliveryId(value: unknown): value is string {
	return typeof value === "string" && DELIVERY_ID.test(value);
}

/** Total attempts, including the first, kept within 1..7. */
export function clampWebhookAttempts(attempts: number): number {
	if (!Number.isFinite(attempts)) return WEBHOOK_MAX_ATTEMPTS;
	return Math.min(WEBHOOK_MAX_ATTEMPTS, Math.max(1, Math.trunc(attempts)));
}

/**
 * Delay before the first attempt. The dispatcher sets `next_retry_at` on a
 * row it held back for the endpoint's outbound rate limit; queuing that row
 * again must not skip the hold.
 */
export function firstAttemptDelayMs(
	nextRetryAt: Date | null,
	now: Date,
): number {
	if (!nextRetryAt) return 0;
	return Math.max(0, nextRetryAt.getTime() - now.getTime());
}

/** The row fields that decide whether a delivery may be queued. */
export type EnqueueCandidate = {
	status: "pending" | "success" | "failed" | "retrying";
	attemptNumber: number;
	webhookDeletedAt: Date | null;
};

/**
 * Only a delivery that was never attempted may be queued from outside the
 * worker. Anything already attempted (or finished) stays as it is, so a
 * forged or replayed message can't resurrect it, and a deleted endpoint
 * gets nothing.
 */
export function canEnqueueDelivery(row: EnqueueCandidate): boolean {
	return (
		row.status === "pending" &&
		row.attemptNumber === 0 &&
		row.webhookDeletedAt === null
	);
}
