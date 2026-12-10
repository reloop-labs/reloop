import { createHash } from "node:crypto";
import { toolsConfig } from "@be/tools/tools.config";
import { withDeadline } from "@be/tools/utils/deadline";
import { redis } from "@be/tools/utils/loader";
import { createError, log } from "evlog";

const REDIS_DEADLINE_MS = 250;

/**
 * Approximate outbound DNS queries one request triggers. Charged against the
 * global per-minute budget only on a cache miss.
 */
export const DNS_COST = {
	lookalike: 260, // 65 permutations x NS/A/MX/TXT
	blocklist: 450, // up to 10 IPs x ~45 DNSBL zones
	domainReputation: 80, // auth-checker + domain DNSBLs + NS/A/PTR + TLS
	authChecker: 25, // SPF/DMARC/MX/BIMI/MTA-STS + up to 12 DKIM selectors
	whoSends: 35, // auth-checker + nested SPF
	domainAge: 30, // auth-checker + NS + RDAP
	batchPerAddress: 3, // MX + disposable DNSBL + implicit-MX A
} as const;

type BudgetOptions = {
	/**
	 * Refuse when Redis can't be reached. Use it where overspending costs
	 * money (Gemini); DNS budgets fail open like the rate limiter so a Redis
	 * blip doesn't take the tools down.
	 */
	failClosed?: boolean;
};

function busyError(why: string, retryAfterSeconds: number) {
	return createError({
		status: 503,
		message: "This tool is busy right now",
		why,
		fix: `Try again in ${retryAfterSeconds} second(s).`,
	});
}

/**
 * Charge `cost` units against a global (all callers, all instances) budget of
 * `limit` per fixed window. Throws a 503 once the window is spent. The window
 * index is part of the key, so a counter that lost its TTL can never lock the
 * budget beyond its own window.
 */
export async function chargeGlobalBudget(
	name: string,
	cost: number,
	limit: number,
	windowSeconds: number,
	options: BudgetOptions = {},
): Promise<void> {
	const windowIndex = Math.floor(Date.now() / 1000 / windowSeconds);
	const key = `budget:${name}:${windowIndex}`;
	const retryAfter =
		windowSeconds - (Math.floor(Date.now() / 1000) % windowSeconds);

	let used: number;
	try {
		used = await withDeadline(
			(async () => {
				const total = await redis.incrementBy(key, cost);
				if (total === cost) await redis.expire(key, windowSeconds * 2);
				return total;
			})(),
			REDIS_DEADLINE_MS,
			"Budget Redis",
		);
	} catch (err) {
		log.error({
			error: err instanceof Error ? err.message : String(err),
			message: `Global budget "${name}" unavailable — ${options.failClosed ? "refusing" : "failing open"}`,
		});
		if (options.failClosed) {
			throw busyError("The usage budget for this tool cannot be checked.", 60);
		}
		return;
	}

	if (used > limit) {
		throw busyError(
			"This free tool has reached its global usage limit for now.",
			retryAfter,
		);
	}
}

const inFlight = new Map<string, Promise<unknown>>();

/**
 * Run an expensive anonymous lookup at most once per `ttlSeconds` per input:
 * a cached result is served without touching DNS, concurrent identical
 * requests share one run, and a miss is charged to the global DNS budget
 * first. Errors are never cached.
 */
export async function cachedFanout<T>(options: {
	tool: string;
	input: string;
	ttlSeconds: number;
	dnsCost: number;
	run: () => Promise<T>;
	/** Return false for results that must not be cached (e.g. error bodies). */
	shouldCache?: (result: T) => boolean;
}): Promise<T> {
	const digest = createHash("sha256")
		.update(options.input.trim().toLowerCase())
		.digest("hex")
		.slice(0, 32);
	const key = `cache:${options.tool}:${digest}`;

	const cached = await withDeadline(
		redis.get<T>(key),
		REDIS_DEADLINE_MS,
		"Fanout cache",
	).catch(() => undefined);
	if (cached !== undefined && cached !== null) return cached;

	const pending = inFlight.get(key);
	if (pending) return pending as Promise<T>;

	const work = (async () => {
		await chargeGlobalBudget(
			"dns",
			options.dnsCost,
			toolsConfig.TOOLS_DNS_QUERIES_PER_MINUTE,
			60,
		);
		const result = await options.run();
		if (options.shouldCache?.(result) ?? true) {
			void withDeadline(
				redis.set(key, result, options.ttlSeconds),
				REDIS_DEADLINE_MS,
				"Fanout cache",
			).catch(() => {});
		}
		return result;
	})();

	inFlight.set(key, work);
	try {
		return await work;
	} finally {
		inFlight.delete(key);
	}
}

/** True unless a `set.status`-style controller flagged an error response. */
export function isSuccessStatus(status: unknown): boolean {
	return !(typeof status === "number" && status >= 400);
}

type StatusSetter = { status?: number | string };

/**
 * `cachedFanout` for controllers that report errors through `set.status`
 * instead of throwing. The status travels with the cached body so a request
 * that shares another's in-flight run still gets the right status code.
 */
export async function cachedStatusTool<T>(options: {
	tool: string;
	input: string;
	ttlSeconds: number;
	dnsCost: number;
	set: StatusSetter;
	run: (set: StatusSetter) => Promise<T>;
}): Promise<T> {
	const outcome = await cachedFanout({
		tool: options.tool,
		input: options.input,
		ttlSeconds: options.ttlSeconds,
		dnsCost: options.dnsCost,
		run: async () => {
			const local: StatusSetter = {};
			const body = await options.run(local);
			return { body, status: local.status };
		},
		shouldCache: (result) => isSuccessStatus(result.status),
	});
	if (outcome.status !== undefined) options.set.status = outcome.status;
	return outcome.body;
}
