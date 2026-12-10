import { RedisCache } from "@reloop/cache/redis-client";
import { creditsConfig } from "@reloop/credits/credits.config";
import { log } from "evlog";

/**
 * Short-term dedupe in Redis (SET NX), until the database has unique keys
 * for processed webhooks and metered sends. A Redis outage fails open: the
 * handlers below stay idempotent on their own data (grants keyed on the
 * order id, refunds on the cumulative amount, periods that only move
 * forward), so a missed dedupe costs a no-op, never a double grant.
 */
export type DedupeStore = {
	setIfAbsent(
		key: string,
		value: unknown,
		ttlSeconds: number,
	): Promise<boolean>;
	get<T>(key: string): Promise<T | undefined>;
	setStrict(key: string, value: unknown, ttlSeconds?: number): Promise<void>;
	delete(key: string): Promise<void>;
};

export const creditsRedis: DedupeStore = new RedisCache(
	"credits",
	86_400,
	creditsConfig.REDIS_URL,
);

/** Polar signs deliveries for ±5 minutes; keep ids far longer than that. */
export const WEBHOOK_DONE_TTL_SECONDS = 7 * 24 * 60 * 60;
/** How long one attempt may hold a delivery before a retry may take over. */
export const WEBHOOK_PROCESSING_TTL_SECONDS = 5 * 60;
/** Bus events are deduped for as long as a publisher could resend them. */
export const BUS_EVENT_TTL_SECONDS = 7 * 24 * 60 * 60;

export type WebhookClaim =
	| { state: "claimed"; key: string }
	| { state: "done" }
	| { state: "in_progress" }
	| { state: "unavailable" };

/**
 * Claim a Polar delivery by its `webhook-id`. "done" means it was already
 * applied (a replay or a duplicate): answer 2xx and do nothing. "in_progress"
 * means another attempt holds it: answer non-2xx so Polar retries later
 * instead of losing the event if that attempt fails.
 */
export async function claimWebhookDelivery(
	store: DedupeStore,
	webhookId: string,
): Promise<WebhookClaim> {
	const key = `polar-webhook:${webhookId}`;
	try {
		if (
			await store.setIfAbsent(key, "processing", WEBHOOK_PROCESSING_TTL_SECONDS)
		) {
			return { state: "claimed", key };
		}
		const current = await store.get<string>(key);
		return current === "done" ? { state: "done" } : { state: "in_progress" };
	} catch (error) {
		log.warn({
			message: "Polar webhook dedupe unavailable; processing without it",
			error,
		});
		return { state: "unavailable" };
	}
}

export async function completeWebhookDelivery(
	store: DedupeStore,
	key: string,
): Promise<void> {
	try {
		await store.setStrict(key, "done", WEBHOOK_DONE_TTL_SECONDS);
	} catch (error) {
		log.warn({ message: "Failed to record processed Polar webhook", error });
	}
}

/** Let Polar's retry run again after a failed attempt. */
export async function releaseWebhookDelivery(
	store: DedupeStore,
	key: string,
): Promise<void> {
	await store.delete(key);
}

/**
 * Claim a bus event (core NATS can deliver a publish twice, e.g. a publisher
 * retry). Returns false only when the event was already claimed; a Redis
 * failure returns true so the database-level check still runs.
 */
export async function claimBusEvent(
	store: DedupeStore,
	key: string,
): Promise<boolean> {
	try {
		return await store.setIfAbsent(key, "1", BUS_EVENT_TTL_SECONDS);
	} catch (error) {
		log.warn({ message: "Bus event dedupe unavailable", key, error });
		return true;
	}
}
