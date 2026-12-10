import { toolsConfig } from "@be/tools/tools.config";
import { requestClientIp } from "@be/tools/utils/client-ip";
import { withDeadline } from "@be/tools/utils/deadline";
import { redis } from "@be/tools/utils/loader";
import {
	applyResponseHeaders,
	buildRateLimitHeaders,
} from "@reloop/auth/middleware";
import { Elysia } from "elysia";
import { log } from "evlog";

const { rateLimitMax, rateLimitWindowSeconds } = toolsConfig.constants;

const REDIS_DEADLINE_MS = 250;

/**
 * Count one hit in a fixed window and return the new count and the seconds
 * left in the window.
 *
 * A negative TTL means the key carries no expiry (the EXPIRE after the first
 * INCR failed, or the process died between the two), so the count would climb
 * forever and lock the caller out for good. Re-arm the window instead. Every
 * fixed-window counter in this service goes through here for that reason.
 */
export async function consumeWindow(
	key: string,
	windowSeconds: number,
): Promise<{ count: number; ttl: number }> {
	const count = await redis.increment(key);
	if (count === 1) await redis.expire(key, windowSeconds);

	let ttl = await redis.ttl(key);
	if (ttl < 0) {
		await redis.expire(key, windowSeconds);
		ttl = windowSeconds;
	}

	return { count, ttl };
}

/** A per-IP budget. `bucket` is part of the Redis key, so tiers never share counts. */
export type RateLimitTier = {
	bucket: string;
	max: number;
	windowSeconds: number;
};

export const RATE_LIMIT_TIERS = {
	/** Single cheap lookups (one address, one record type). Key kept from v1. */
	standard: {
		bucket: "check",
		max: rateLimitMax,
		windowSeconds: rateLimitWindowSeconds,
	},
	/**
	 * Tools that fan out to hundreds of DNS/DNSBL queries per request
	 * (lookalike-watch, blocklist-check, domain-reputation). Low, because each
	 * request costs third parties far more than it costs us.
	 */
	heavy: {
		bucket: "heavy",
		max: toolsConfig.constants.heavyRateLimitMax,
		windowSeconds: rateLimitWindowSeconds,
	},
	/** Status polls: Redis reads only, but still anonymous. */
	poll: {
		bucket: "poll",
		max: toolsConfig.constants.pollRateLimitMax,
		windowSeconds: rateLimitWindowSeconds,
	},
	/** Anonymous raw-MIME ingestion for the deliverability tester. */
	inject: {
		bucket: "inject",
		max: toolsConfig.constants.injectRateLimitMax,
		windowSeconds: rateLimitWindowSeconds,
	},
} as const satisfies Record<string, RateLimitTier>;

type LimitOutcome = {
	limited: boolean;
	remaining: number;
	retryAfter: number;
};

export async function checkRateLimit(
	ip: string,
	tier: RateLimitTier = RATE_LIMIT_TIERS.standard,
): Promise<LimitOutcome> {
	const key = `rate-limit:${tier.bucket}:${ip}`;

	try {
		const { count, ttl } = await withDeadline(
			consumeWindow(key, tier.windowSeconds),
			REDIS_DEADLINE_MS,
			"Rate limiter Redis",
		);

		if (count > tier.max) {
			return {
				limited: true,
				remaining: 0,
				retryAfter: Math.max(ttl, 1),
			};
		}

		return {
			limited: false,
			remaining: Math.max(0, tier.max - count),
			retryAfter: ttl > 0 ? ttl : tier.windowSeconds,
		};
	} catch (err) {
		log.error({
			error: err instanceof Error ? err.message : String(err),
			message: "Rate limiter Redis error — failing open",
		});
		return {
			limited: false,
			remaining: tier.max,
			retryAfter: tier.windowSeconds,
		};
	}
}

type LimitedBody = { message: string; why: string; fix: string };

/**
 * Consume one hit for the caller's IP in `tier`, write the RateLimit headers
 * and return the 429 body when the caller is over budget (null otherwise).
 */
async function limit(
	request: Request,
	server: Parameters<typeof requestClientIp>[1],
	headers: Record<string, string | number>,
	tier: RateLimitTier,
): Promise<LimitedBody | null> {
	const ip = requestClientIp(request, server, "unknown");
	const result = await checkRateLimit(ip, tier);

	applyResponseHeaders(
		headers as Record<string, string>,
		buildRateLimitHeaders({
			limit: tier.max,
			remaining: result.remaining,
			resetSeconds: result.retryAfter || tier.windowSeconds,
			retryAfter: result.limited ? result.retryAfter : undefined,
		}),
	);

	if (!result.limited) return null;
	return {
		message: "Too many requests",
		why: `This endpoint allows ${tier.max} checks per ${tier.windowSeconds}s from one IP address.`,
		fix: `Wait ${result.retryAfter} second(s) before retrying.`,
	};
}

/**
 * Per-IP limits for the anonymous tools. Every public route must opt into
 * one of these macros; the platform-wide `apiRateLimitPlugin` (600/min)
 * alone is far too loose for endpoints that fan out to DNS.
 */
export const rateLimitPlugin = new Elysia({
	name: "rate-limit-tools",
}).macro({
	rateLimit: {
		async resolve({ status, set, request, server }) {
			const denied = await limit(
				request,
				server,
				set.headers,
				RATE_LIMIT_TIERS.standard,
			);
			if (denied) return status(429, denied);
		},
	},
	heavyRateLimit: {
		async resolve({ status, set, request, server }) {
			const denied = await limit(
				request,
				server,
				set.headers,
				RATE_LIMIT_TIERS.heavy,
			);
			if (denied) return status(429, denied);
		},
	},
	pollRateLimit: {
		async resolve({ status, set, request, server }) {
			const denied = await limit(
				request,
				server,
				set.headers,
				RATE_LIMIT_TIERS.poll,
			);
			if (denied) return status(429, denied);
		},
	},
});
