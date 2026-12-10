/**
 * Rate limits for RFC 8058 one-click unsubscribe.
 *
 * Gmail and Yahoo POST unsubscribes from a small pool of shared egress IPs,
 * so a per-IP limit turns a burst of legitimate unsubscribes into 429s and
 * lost opt-outs. Instead:
 *  - a correctly signed token is never refused. Its work is bounded per
 *    contact: past {@link CONTACT_MAX} hits in a window the contact was
 *    already unsubscribed by the earlier hits, so we answer success without
 *    touching the database again.
 *  - only tokens that fail verification are limited per IP.
 */

/** Signed requests per contact per window before we skip the database. */
export const CONTACT_MAX = 20;
/** Unverifiable tokens per IP per window before 429. */
export const INVALID_PER_IP_MAX = 30;
export const WINDOW_SECONDS = 60;

export type CounterStore = {
	/** INCR on the raw key. */
	increment(key: string): Promise<number>;
	expire(key: string, seconds: number): Promise<unknown>;
	ttl(key: string): Promise<number>;
};

/**
 * Counts a hit in a fixed window and returns the count, or undefined when
 * Redis is unavailable (callers fail open). A key left without an expiry
 * (EXPIRE failed after INCR) is re-armed, so a counter can never stick at
 * "over the limit" forever.
 */
async function hit(
	store: CounterStore,
	key: string,
): Promise<number | undefined> {
	try {
		const count = await store.increment(key);
		if (count === 1) {
			await store.expire(key, WINDOW_SECONDS);
		} else if ((await store.ttl(key)) < 0) {
			await store.expire(key, WINDOW_SECONDS);
			return 1;
		}
		return count;
	} catch {
		return undefined;
	}
}

/** True when this contact's one-click work was already done this window. */
export async function contactBudgetSpent(
	store: CounterStore,
	organizationId: string,
	contactId: string,
): Promise<boolean> {
	const count = await hit(
		store,
		`rate-limit:mgmt:one-click-contact:${organizationId}:${contactId}`,
	);
	return count !== undefined && count > CONTACT_MAX;
}

/** Counts an unverifiable token; true when the IP is over its limit. */
export async function invalidTokenLimited(
	store: CounterStore,
	ip: string | undefined,
): Promise<boolean> {
	if (!ip) return false;
	const count = await hit(store, `rate-limit:mgmt:one-click-invalid:${ip}`);
	return count !== undefined && count > INVALID_PER_IP_MAX;
}
