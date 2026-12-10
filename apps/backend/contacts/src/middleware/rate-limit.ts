import { contactsConfig } from "@be/contacts/contacts.config";
import { redis } from "@be/contacts/utils/loader";
import {
	applyResponseHeaders,
	buildRateLimitHeaders,
	clientIp,
} from "@reloop/auth/middleware";
import { Elysia } from "elysia";
import { log } from "evlog";

export interface RateLimitOptions {
	max: number;
	windowSeconds: number;
	namespace: string;
}

async function checkRateLimit(
	identifier: string,
	opts: RateLimitOptions,
): Promise<{ limited: boolean; remaining: number; retryAfter: number }> {
	const key = `rate-limit:mgmt:${opts.namespace}:${identifier}`;

	try {
		const count = await redis.increment(key);

		if (count === 1) {
			await redis.expire(key, opts.windowSeconds);
		} else if ((await redis.ttl(key)) === -1) {
			// INCR and EXPIRE are separate calls: if EXPIRE failed, the key
			// would never expire and the caller would be limited forever.
			// Re-arm the window and count this request as its first.
			await redis.expire(key, opts.windowSeconds);
			return {
				limited: false,
				remaining: opts.max - 1,
				retryAfter: opts.windowSeconds,
			};
		}

		const remaining = Math.max(0, opts.max - count);

		if (count > opts.max) {
			const retryAfter = await redis.ttl(key);
			return {
				limited: true,
				remaining: 0,
				retryAfter: Math.max(retryAfter, 1),
			};
		}

		const ttl = await redis.ttl(key);
		return {
			limited: false,
			remaining,
			retryAfter: ttl > 0 ? ttl : opts.windowSeconds,
		};
	} catch (err) {
		log.error({
			message: "Rate limiter Redis error — failing open",
			error: err instanceof Error ? err.message : String(err),
		});
		return {
			limited: false,
			remaining: opts.max,
			retryAfter: opts.windowSeconds,
		};
	}
}

/**
 * Extracts the best available client identifier for rate limiting.
 *
 * Priority:
 *  1. organizationId (authenticated requests — correct tenant scoping)
 *  2. The client IP under the shared policy (unauthenticated requests like
 *     the public preferences endpoints): the X-Forwarded-For entry our proxy
 *     wrote, then the socket peer. cf-connecting-ip and x-real-ip are
 *     client-controlled and ignored.
 */
function getRateLimitIdentifier(
	context: Record<string, unknown>,
	request: Request,
	peerIp: string | undefined,
): string | undefined {
	const organizationId = context.organizationId as string | undefined;
	if (organizationId) return organizationId;

	return clientIp(request.headers, peerIp);
}

export function rateLimitPlugin(opts: RateLimitOptions) {
	return new Elysia({ name: `rate-limit-${opts.namespace}` }).macro({
		rateLimit: {
			async resolve(context) {
				if (contactsConfig.NODE_ENV === "development") {
					return;
				}

				const identifier = getRateLimitIdentifier(
					context as Record<string, unknown>,
					context.request,
					context.server?.requestIP(context.request)?.address,
				);

				if (!identifier) return;

				const { status, set } = context;
				const result = await checkRateLimit(identifier, opts);

				const headers = buildRateLimitHeaders({
					limit: opts.max,
					remaining: result.remaining,
					resetSeconds: result.retryAfter || opts.windowSeconds,
					retryAfter: result.limited ? result.retryAfter : undefined,
				});
				applyResponseHeaders(set.headers as Record<string, string>, headers);

				if (result.limited) {
					return status(429, {
						message: "Too many requests",
						why: `You have exceeded the limit of ${opts.max} requests per ${opts.windowSeconds}s window for this operation.`,
						fix: `Wait ${result.retryAfter} second(s) before retrying.`,
						retryAfter: result.retryAfter,
					});
				}
			},
		},
	});
}
