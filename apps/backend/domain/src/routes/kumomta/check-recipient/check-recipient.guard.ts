import { isInternalSecret } from "@reloop/domain/lib/internal-secret";
import { createError } from "evlog";

/**
 * Who may ask whether an address has a mailbox.
 *
 * `/check-recipient` answers "does this address exist?", which is mailbox
 * enumeration if anyone can ask. It exists for the inbound KumoMTA, which
 * today does not send the internal secret (apps/backend/inbound/policy/
 * inbound.lua), so refusing anonymous callers outright would reject all
 * inbound mail. Until the MTA sends the secret:
 *
 * - a caller with the internal secret is trusted and never limited;
 * - a caller with a *wrong* secret is refused (misconfigured or guessing);
 * - an anonymous caller gets a per-IP budget of misses (unknown addresses),
 *   so walking a wordlist stops quickly while mail to real mailboxes keeps
 *   flowing. A 429 makes KumoMTA answer 451, so senders retry, not bounce.
 *
 * Once inbound.lua sends the secret, set CHECK_RECIPIENT_REQUIRE_SECRET=true
 * to refuse anonymous callers entirely.
 */

export interface MissCounterStore {
	get<T>(key: string): Promise<T | undefined>;
	/** INCR, setting the TTL on creation. Fails open (returns 1). */
	incrementWithTtl(key: string, ttlSeconds: number): Promise<number>;
}

export interface CheckRecipientGuardOptions {
	store: MissCounterStore;
	requireSecret: boolean;
	/** Unknown-address lookups allowed per IP per window. */
	maxMisses: number;
	windowSeconds: number;
	/** Injected for tests; defaults to the configured internal secret. */
	internalSecret?: string;
}

export type CheckRecipientCaller =
	| { kind: "internal" }
	| { kind: "anonymous"; missKey: string };

const missKey = (ip: string): string => `check-recipient:miss:${ip}`;

function tooManyMisses(windowSeconds: number) {
	return createError({
		status: 429,
		message: "Too many requests",
		why: "Too many lookups of unknown recipients from this address.",
		fix: `Wait ${windowSeconds} seconds before retrying.`,
	});
}

/**
 * Decides whether this lookup may run. Throws 401/429; otherwise returns the
 * caller so `recordResult` can charge misses to anonymous callers.
 */
export async function admitCheckRecipient(
	opts: CheckRecipientGuardOptions,
	secretHeader: string | null | undefined,
	ip: string | undefined,
): Promise<CheckRecipientCaller> {
	if (secretHeader !== undefined && secretHeader !== null) {
		// `undefined` falls back to the configured secret (default parameter).
		if (isInternalSecret(secretHeader, opts.internalSecret)) {
			return { kind: "internal" };
		}
		throw createError({
			status: 401,
			message: "Unauthorized",
			why: "Internal secret is not valid",
			fix: "This endpoint is only for Reloop's own mail servers.",
		});
	}
	if (opts.requireSecret) {
		throw createError({
			status: 401,
			message: "Unauthorized",
			why: "Internal secret required",
			fix: "This endpoint is only for Reloop's own mail servers.",
		});
	}
	// No IP at all is unusual (no socket peer); share one bucket rather than
	// letting such callers go unlimited.
	const key = missKey(ip ?? "unknown");
	const misses = Number((await opts.store.get<number>(key)) ?? 0);
	if (misses >= opts.maxMisses) throw tooManyMisses(opts.windowSeconds);
	return { kind: "anonymous", missKey: key };
}

/** Charges an anonymous caller for a lookup of an unknown address. */
export async function recordCheckRecipientResult(
	opts: CheckRecipientGuardOptions,
	caller: CheckRecipientCaller,
	allowed: boolean,
): Promise<void> {
	if (caller.kind !== "anonymous" || allowed) return;
	await opts.store.incrementWithTtl(caller.missKey, opts.windowSeconds);
}
