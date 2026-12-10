import { TemplateErrors } from "@be/template/error/template.error";

/** The two raw-key counter ops we need; RedisCache implements both. */
export type CounterStore = {
	increment(rawKey: string): Promise<number>;
	expire(rawKey: string, seconds: number): Promise<number>;
};

export type RateLimitRule = {
	/** Namespaced identity, e.g. `ai:org:<orgId>`. */
	key: string;
	max: number;
	windowSeconds: number;
};

const KEY_PREFIX = "template:rl";

/**
 * Fixed-window counter. The window index is part of the key, so a key that
 * somehow lost its TTL can never block a later window.
 */
export async function hitRateLimit(
	store: CounterStore,
	rule: RateLimitRule,
	now: number = Date.now(),
): Promise<{ allowed: boolean; retryAfterSeconds: number }> {
	const nowSeconds = Math.floor(now / 1000);
	const window = Math.floor(nowSeconds / rule.windowSeconds);
	const rawKey = `${KEY_PREFIX}:${rule.key}:${window}`;
	const count = await store.increment(rawKey);
	if (count === 1) {
		await store.expire(rawKey, rule.windowSeconds + 1);
	}
	const retryAfterSeconds = Math.max(
		1,
		(window + 1) * rule.windowSeconds - nowSeconds,
	);
	return { allowed: count <= rule.max, retryAfterSeconds };
}

/**
 * Consume one unit from every rule, throwing 429 on the first that is
 * exhausted. These limits guard paid resources (LLM tokens, outbound mail),
 * so a Redis failure fails closed with 503 instead of silently waving the
 * request through.
 */
export async function enforceRateLimits(
	store: CounterStore,
	what: string,
	rules: RateLimitRule[],
): Promise<void> {
	for (const rule of rules) {
		let result: { allowed: boolean; retryAfterSeconds: number };
		try {
			result = await hitRateLimit(store, rule);
		} catch {
			throw TemplateErrors.rateLimiterUnavailable();
		}
		if (!result.allowed) {
			throw TemplateErrors.rateLimited(what, result.retryAfterSeconds);
		}
	}
}

export function envInt(name: string, fallback: number): number {
	const raw = Number(process.env[name]);
	return Number.isFinite(raw) && raw > 0 ? Math.floor(raw) : fallback;
}
