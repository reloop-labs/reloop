import { createHash } from "node:crypto";
import { apiError } from "@reloop/auth/middleware/api-errors";
import {
	type ClientIpPolicy,
	clientIp,
	clientIpPolicyFromEnv,
} from "@reloop/auth/middleware/client-ip";
import { sanitizeInternalSecret } from "@reloop/auth/middleware/internal-secret";
import { extractSessionToken } from "@reloop/auth/middleware/keys";
import {
	applyResponseHeaders,
	buildRateLimitHeaders,
} from "@reloop/auth/middleware/rate-limit-headers";
import { extractApiKey } from "@reloop/auth/middleware/resolve/extract-api-key";
import { timingSafeStringEqual } from "@reloop/auth/middleware/resolve/resolve-internal-auth";
import { INTERNAL_SECRET_HEADER } from "@reloop/auth/middleware/types";
import { RedisCache } from "@reloop/cache/redis-client";
import { Elysia, StatusMap } from "elysia";
import { log } from "evlog";

/** Raw-key counter ops. */
export type ApiRateLimitRedis = {
	increment(rawKey: string): Promise<number>;
	expire(rawKey: string, seconds: number): Promise<number>;
	ttl(rawKey: string): Promise<number>;
	/** Current value of a counter, 0 when absent. */
	count(rawKey: string): Promise<number>;
};

export type ApiRateLimitOptions = {
	redisUrl?: string;
	/** Test override. */
	redis?: ApiRateLimitRedis;
	/**
	 * Requests per window per credential (or per IP without one). Defaults to
	 * API_RATE_LIMIT_MAX or 600.
	 */
	max?: number;
	/**
	 * Requests per window per client IP, whatever they carry. Defaults to
	 * API_RATE_LIMIT_IP_MAX or 3000.
	 */
	ipMax?: number;
	/** Window length. Defaults to API_RATE_LIMIT_WINDOW_SECONDS or 60. */
	windowSeconds?: number;
	/** 401 responses per IP per window. Defaults to API_AUTH_FAIL_MAX or 30. */
	authFailMax?: number;
	/** Defaults to API_AUTH_FAIL_WINDOW_SECONDS or 60. */
	authFailWindowSeconds?: number;
	/**
	 * Requests carrying this internal secret skip the limit, so service fan-out
	 * from one egress IP is never throttled. Defaults to RELOOP_INTERNAL_SECRET.
	 */
	internalSecret?: string;
	/** Defaults to TRUSTED_PROXY_HOPS / TRUST_CLOUDFLARE_HEADERS. */
	clientIpPolicy?: ClientIpPolicy;
	/**
	 * Exact request paths whose traffic is relayed by one trusted machine on
	 * behalf of many customers (KumoMTA's SMTP AUTH and Dovecot's IMAP login
	 * checks), so every request arrives from the same IP. Per-IP limits (the
	 * failed-auth throttle and the IP ceiling) would let one customer's wrong
	 * passwords lock out everyone, so these paths only get the per-credential
	 * bucket.
	 */
	perIpExemptPaths?: readonly string[];
};

const REDIS_DEADLINE_MS = 250;
const KEY_PREFIX = "rl:api";
const IP_TOTAL_PREFIX = "rl:api:ipall";
const AUTH_FAIL_PREFIX = "rl:api:authfail:ip";
const USAGE_LIMITS_DOCS = "https://reloop.sh/docs/api/usage-limits";

function envInt(name: string, fallback: number): number {
	const value = Number(process.env[name]);
	return Number.isInteger(value) && value > 0 ? value : fallback;
}

function pathnameOf(request: Request): string {
	try {
		return new URL(request.url).pathname.replace(/\/+$/, "") || "/";
	} catch {
		return request.url;
	}
}

/**
 * Health probes skip the limiter: `GET /api/<service>/health`,
 * `GET /api/<service>/healthz` and `GET /healthz`, exactly. Anything else that
 * merely ends in `/health` (e.g. `DELETE /api/x/v1/files/health`) is limited
 * like any request.
 */
export function isHealthProbe(request: Request): boolean {
	if (request.method !== "GET") return false;
	const path = pathnameOf(request);
	return path === "/healthz" || /^\/api\/[^/]+\/healthz?$/.test(path);
}

const hash = (value: string) =>
	createHash("sha256").update(value).digest("hex").slice(0, 32);

/**
 * Bucket per credential so one customer behind a shared IP (or many keys on
 * one IP) is metered fairly; anonymous traffic falls back to the client IP.
 */
function clientKey(request: Request, ip: string): string {
	const apiKey = extractApiKey(request.headers);
	if (apiKey) return `key:${hash(apiKey)}`;

	const session = extractSessionToken(request.headers.get("cookie"));
	if (session) return `session:${hash(session)}`;

	return `ip:${ip}`;
}

async function consume(
	redis: ApiRateLimitRedis,
	key: string,
	windowSeconds: number,
): Promise<{ count: number; ttl: number }> {
	const count = await redis.increment(key);
	if (count === 1) await redis.expire(key, windowSeconds);

	// A key without an expiry would count forever; re-arm the window.
	let ttl = await redis.ttl(key);
	if (ttl < 0) {
		await redis.expire(key, windowSeconds);
		ttl = windowSeconds;
	}
	return { count, ttl };
}

function withDeadline<T>(promise: Promise<T>, ms: number): Promise<T> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	return Promise.race([
		promise,
		new Promise<never>((_, reject) => {
			timer = setTimeout(
				() => reject(new Error(`timed out after ${ms}ms`)),
				ms,
			);
		}),
	]).finally(() => clearTimeout(timer));
}

const errorMessage = (err: unknown) =>
	err instanceof Error ? err.message : String(err);

type Scope = "client" | "ip";
type Bucket = { key: string; max: number; scope: Scope };
type Hit = { max: number; count: number; ttl: number; scope: Scope };

const isLimited = (hit: Hit) => hit.count > hit.max;

/**
 * The bucket that decides the response and its headers: a limited one (the
 * longest wait first), else the one with the fewest requests left.
 */
function stricter(hits: Hit[]): Hit | undefined {
	// Same order as Rust's `max_by_key((limited, -remaining, ttl))`, which
	// keeps the last of equal buckets.
	const rank = (hit: Hit) => [
		isLimited(hit) ? 1 : 0,
		hit.count - hit.max,
		hit.ttl,
	];
	let best: Hit | undefined;
	let bestRank: number[] = [];
	for (const hit of hits) {
		const r = rank(hit);
		const i = r.findIndex((v, n) => v !== bestRank[n]);
		if (!best || i === -1 || (r[i] ?? 0) > (bestRank[i] ?? 0)) {
			best = hit;
			bestRank = r;
		}
	}
	return best;
}

/** The HTTP status Elysia sent, however the handler or a hook produced it. */
function sentStatus(responseValue: unknown, status: unknown): number {
	if (responseValue instanceof Response) return responseValue.status;
	// `status(401, body)`, returned from a handler, hook or macro.
	if (responseValue && typeof responseValue === "object") {
		const { code } = responseValue as { code?: unknown };
		if (typeof code === "number" && "response" in responseValue) return code;
	}
	if (typeof status === "number") return status;
	if (typeof status === "string" && status in StatusMap) {
		return StatusMap[status as keyof typeof StatusMap];
	}
	return 200;
}

function defaultRedis(windowSeconds: number, url?: string): ApiRateLimitRedis {
	const cache = new RedisCache(KEY_PREFIX, windowSeconds, url);
	return {
		increment: (key) => cache.increment(key),
		expire: (key, seconds) => cache.expire(key, seconds),
		ttl: (key) => cache.ttl(key),
		// RedisCache.get prefixes keys with `rl:api:`; strip it to read the raw
		// key. It returns undefined on errors, which reads as 0 (fail open).
		count: async (key) => {
			if (!key.startsWith(`${KEY_PREFIX}:`)) {
				throw new Error(`count() needs a ${KEY_PREFIX}:* key`);
			}
			const value = await cache.get<number | string>(
				key.slice(KEY_PREFIX.length + 1),
			);
			const count = Number(value ?? 0);
			return Number.isFinite(count) ? count : 0;
		},
	};
}

/**
 * Baseline rate limit for every API request, with `ratelimit-*` headers on
 * every response (including 401/404) so clients and agents can pace
 * themselves. Routes with stricter limiters overwrite these headers with
 * their own. Buckets live in Redis under `rl:api:*` and are shared with every
 * service, Bun and Rust (`reloop_service::middleware::rate_limit`), so keys,
 * limits and responses must match. Fails open when Redis is slow or down.
 * Apply once on the root app, before routes.
 *
 * Every request counts against two buckets and is rejected when either is
 * over its ceiling:
 * - client (`max`, 600): `rl:api:key:<hash>` for an API key,
 *   `rl:api:session:<hash>` for a session cookie, else `rl:api:ip:<ip>`. One
 *   bucket per credential, so customers behind a shared IP are metered
 *   separately.
 * - IP total (`ipMax`, 3000): `rl:api:ipall:<ip>`, all requests from the
 *   client IP whatever they carry.
 *
 * The client bucket is keyed on the credential before it is validated, so
 * inventing a new API key per request would otherwise get a fresh 600/min
 * bucket each time. The IP-total bucket caps that at 3000/min per IP, high
 * enough for many real users behind one NAT. It is a separate key rather than
 * `rl:api:ip:<ip>` so that credentialed traffic from a busy NAT does not use
 * up the 600/min budget of anonymous requests from it. The headers describe
 * whichever bucket is stricter: the limited one, else the one with fewer
 * requests left.
 *
 * Failed authentication: after `authFailMax` (30) responses with status 401
 * to one client IP within `authFailWindowSeconds` (60), the IP's requests get
 * 429 before any credential lookup until the window ends
 * (`rl:api:authfail:ip:<ip>`). 401s are counted after the response, so early
 * macro returns, returned `status(401)` and thrown errors all count.
 *
 * Exempt: health probes (see {@link isHealthProbe}) and callers presenting
 * the internal secret. The client IP comes from {@link clientIp}.
 */
export function apiRateLimitPlugin(opts: ApiRateLimitOptions = {}) {
	const max = opts.max ?? envInt("API_RATE_LIMIT_MAX", 600);
	const ipMax = opts.ipMax ?? envInt("API_RATE_LIMIT_IP_MAX", 3000);
	const windowSeconds =
		opts.windowSeconds ?? envInt("API_RATE_LIMIT_WINDOW_SECONDS", 60);
	const authFailMax = opts.authFailMax ?? envInt("API_AUTH_FAIL_MAX", 30);
	const authFailWindowSeconds =
		opts.authFailWindowSeconds ?? envInt("API_AUTH_FAIL_WINDOW_SECONDS", 60);
	const internalSecret =
		opts.internalSecret ??
		sanitizeInternalSecret(process.env.RELOOP_INTERNAL_SECRET);
	const ipPolicy = opts.clientIpPolicy ?? clientIpPolicyFromEnv();
	const redis = opts.redis ?? defaultRedis(windowSeconds, opts.redisUrl);
	const perIpExempt = new Set(opts.perIpExemptPaths ?? []);
	/** Failed-auth key of each limited request, read once it is answered. */
	const failKeys = new WeakMap<Request, string>();

	/** Seconds until the key's IP may authenticate again, when blocked. */
	async function authFailBlocked(key: string): Promise<number | undefined> {
		if ((await redis.count(key)) < authFailMax) return undefined;
		return Math.max(await redis.ttl(key), 1);
	}

	async function hitAll(buckets: Bucket[]): Promise<Hit[]> {
		const counted = await Promise.all(
			buckets.map(async (bucket): Promise<Hit | undefined> => {
				try {
					const { count, ttl } = await withDeadline(
						consume(redis, bucket.key, windowSeconds),
						REDIS_DEADLINE_MS,
					);
					return { max: bucket.max, count, ttl, scope: bucket.scope };
				} catch (err) {
					log.error({
						error: errorMessage(err),
						message: "API rate limiter Redis error — failing open",
					});
					return undefined;
				}
			}),
		);
		return counted.filter((hit): hit is Hit => hit !== undefined);
	}

	return new Elysia({ name: "reloop-api-rate-limit" })
		.onRequest(async ({ request, set, server }) => {
			if (isHealthProbe(request)) return;

			const internal = request.headers.get(INTERNAL_SECRET_HEADER);
			if (
				internal &&
				internalSecret &&
				timingSafeStringEqual(internal, internalSecret)
			) {
				return;
			}

			const ip =
				clientIp(
					request.headers,
					server?.requestIP(request)?.address,
					ipPolicy,
				) ?? "unknown";
			const relayed = perIpExempt.has(new URL(request.url).pathname);
			const failKey = `${AUTH_FAIL_PREFIX}:${ip}`;
			if (!relayed) failKeys.set(request, failKey);
			const headers = set.headers as Record<string, string>;

			// Checked first, so a blocked client costs no credential lookup.
			let retryAfter: number | undefined;
			try {
				retryAfter = relayed
					? undefined
					: await withDeadline(authFailBlocked(failKey), REDIS_DEADLINE_MS);
			} catch {
				retryAfter = undefined;
			}
			if (retryAfter !== undefined) {
				applyResponseHeaders(
					headers,
					buildRateLimitHeaders({
						limit: authFailMax,
						remaining: 0,
						resetSeconds: retryAfter,
						retryAfter,
					}),
				);
				set.status = 429;
				return apiError(429, {
					message: "Too many failed authentication attempts",
					why: `This client sent more than ${authFailMax} requests with invalid credentials in ${authFailWindowSeconds}s.`,
					fix: `Check your API key or sign in again, then retry in ${retryAfter} second(s).`,
					link: USAGE_LIMITS_DOCS,
				});
			}

			const hit = stricter(
				await hitAll([
					{
						key: `${KEY_PREFIX}:${clientKey(request, ip)}`,
						max,
						scope: "client",
					},
					...(relayed
						? []
						: [
								{
									key: `${IP_TOTAL_PREFIX}:${ip}`,
									max: ipMax,
									scope: "ip" as const,
								},
							]),
				]),
			);
			if (!hit) return;

			const limited = isLimited(hit);
			const resetSeconds = Math.max(hit.ttl, 1);
			applyResponseHeaders(
				headers,
				buildRateLimitHeaders({
					limit: hit.max,
					remaining: hit.max - hit.count,
					resetSeconds,
					retryAfter: limited ? resetSeconds : undefined,
				}),
			);

			if (limited) {
				set.status = 429;
				const who = hit.scope === "ip" ? "This IP address" : "This client";
				return apiError(429, {
					message: "Too many requests",
					why: `${who} exceeded ${hit.max} API requests per ${windowSeconds}s.`,
					fix: `Wait ${resetSeconds} second(s) before retrying, and pace requests using the ratelimit-remaining and ratelimit-reset headers.`,
					link: USAGE_LIMITS_DOCS,
				});
			}
		})
		.onAfterResponse(({ request, set, responseValue }) => {
			const failKey = failKeys.get(request);
			if (!failKey) return;
			failKeys.delete(request);
			if (sentStatus(responseValue, set.status) !== 401) return;
			withDeadline(
				consume(redis, failKey, authFailWindowSeconds),
				REDIS_DEADLINE_MS,
			).catch((err) => {
				log.error({
					error: errorMessage(err),
					message: "Failed-authentication counter unavailable — not counted",
				});
			});
		})
		.as("global");
}
