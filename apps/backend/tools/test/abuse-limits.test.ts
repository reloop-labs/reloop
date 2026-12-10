import { beforeEach, describe, expect, mock, test } from "bun:test";

/**
 * In-memory Redis with a clock, INCRBY and a switch that makes the next
 * EXPIRE fail (the failure that used to lock IPs out of the session and batch
 * limiters forever).
 */
class MemoryRedis {
	counters = new Map<string, number>();
	storage = new Map<string, unknown>();
	expiries = new Map<string, number>();
	now = 0;
	failNextExpire = false;
	down = false;

	private sweep(key: string): void {
		const at = this.expiries.get(key);
		if (at !== undefined && this.now >= at) {
			this.counters.delete(key);
			this.storage.delete(key);
			this.expiries.delete(key);
		}
	}

	private guard(): void {
		if (this.down) throw new Error("ECONNREFUSED");
	}

	async set(key: string, value: unknown, seconds?: number): Promise<void> {
		this.guard();
		this.storage.set(key, value);
		if (seconds) this.expiries.set(key, this.now + seconds);
	}

	async get<T>(key: string): Promise<T | null> {
		this.guard();
		this.sweep(key);
		return (this.storage.get(key) as T) ?? null;
	}

	async increment(key: string): Promise<number> {
		return this.incrementBy(key, 1);
	}

	async incrementBy(key: string, amount: number): Promise<number> {
		this.guard();
		this.sweep(key);
		const next = (this.counters.get(key) ?? 0) + amount;
		this.counters.set(key, next);
		return next;
	}

	async expire(key: string, seconds: number): Promise<void> {
		this.guard();
		if (this.failNextExpire) {
			this.failNextExpire = false;
			throw new Error("EXPIRE failed");
		}
		this.expiries.set(key, this.now + seconds);
	}

	async ttl(key: string): Promise<number> {
		this.guard();
		this.sweep(key);
		if (!this.counters.has(key) && !this.storage.has(key)) return -2;
		const at = this.expiries.get(key);
		return at === undefined ? -1 : at - this.now;
	}

	async healthCheck(): Promise<boolean> {
		return true;
	}

	reset(): void {
		this.counters.clear();
		this.storage.clear();
		this.expiries.clear();
		this.now = 0;
		this.failNextExpire = false;
		this.down = false;
	}
}

const memory = new MemoryRedis();

mock.module("@be/tools/utils/loader", () => ({
	redis: {
		set: (k: string, v: unknown, s?: number) => memory.set(k, v, s),
		get: <T>(k: string) => memory.get<T>(k),
		increment: (k: string) => memory.increment(k),
		incrementBy: (k: string, n: number) => memory.incrementBy(k, n),
		expire: (k: string, s: number) => memory.expire(k, s),
		ttl: (k: string) => memory.ttl(k),
		healthCheck: () => memory.healthCheck(),
	},
	loader: async () => {},
}));

const { Elysia } = await import("elysia");
const { rateLimitPlugin, RATE_LIMIT_TIERS } = await import(
	"../src/middleware/rate-limit"
);
const { cachedFanout, chargeGlobalBudget } = await import("../src/lib/fanout");
const { toolsConfig } = await import("../src/tools.config");
const { createDeliverabilityTestSession } = await import(
	"../src/routes/tools/deliverability-test/deliverability-test.controllers"
);
const { deliverabilityTestRoute } = await import(
	"../src/routes/tools/deliverability-test/deliverability-test.route"
);
const { createBatchHealthCheckController } = await import(
	"../src/routes/tools/email-health-check/email-health-check.controllers"
);
const { ToolsModel } = await import("../src/model/tools.model");
const { Value } = await import("@sinclair/typebox/value");

beforeEach(() => memory.reset());

function statusOf(error: unknown): number | undefined {
	return (error as { status?: number }).status;
}

describe("per-IP tiers", () => {
	const app = new Elysia()
		.use(rateLimitPlugin)
		.get("/heavy", () => "ok", { heavyRateLimit: true })
		.get("/light", () => "ok", { rateLimit: true });

	const hit = (path: string, ip: string) =>
		app.handle(
			new Request(`http://localhost${path}`, {
				headers: { "x-forwarded-for": ip },
			}),
		);

	test("fan-out tools get their own, much lower, budget", async () => {
		const { max } = RATE_LIMIT_TIERS.heavy;
		expect(max).toBeLessThan(RATE_LIMIT_TIERS.standard.max);
		for (let i = 0; i < max; i++) {
			expect((await hit("/heavy", "198.18.0.1")).status).toBe(200);
		}
		expect((await hit("/heavy", "198.18.0.1")).status).toBe(429);
		// A spent heavy budget doesn't spill into the single-lookup tools.
		expect((await hit("/light", "198.18.0.1")).status).toBe(200);
	});
});

describe("hourly limiters survive a failed EXPIRE", () => {
	test("deliverability sessions: the counter is re-armed instead of locking the IP out", async () => {
		memory.failNextExpire = true;
		// First call: INCR succeeds, EXPIRE throws (caught, fails open).
		await createDeliverabilityTestSession("198.18.1.1");
		for (let i = 1; i < toolsConfig.constants.maxSessionPerIpPerHour; i++) {
			await createDeliverabilityTestSession("198.18.1.1");
		}
		await expect(
			createDeliverabilityTestSession("198.18.1.1"),
		).rejects.toMatchObject({ status: 429 });

		memory.now += 3600;
		await expect(
			createDeliverabilityTestSession("198.18.1.1"),
		).resolves.toHaveProperty("token");
	});

	test("batch checks: same", async () => {
		const deps = {
			lookupMx: async () => ({
				status: "ok" as const,
				records: ["mx.example"],
			}),
		};
		const submit = () =>
			createBatchHealthCheckController(
				{ body: { emails: ["a@example.com"] }, clientIp: "198.18.2.2" },
				deps,
			);

		memory.failNextExpire = true;
		for (let i = 0; i < toolsConfig.constants.maxBatchJobsPerIpPerHour; i++) {
			await submit();
			await Bun.sleep(5); // let the in-process job finish and free its slot
		}
		await expect(submit()).rejects.toMatchObject({ status: 429 });

		memory.now += 3600;
		await expect(submit()).resolves.toHaveProperty("token");
	});
});

describe("batch input bounds", () => {
	test("rejects an emails array over the cap before parsing", () => {
		const emails = Array.from(
			{ length: toolsConfig.constants.maxBatchAddresses + 1 },
			(_, i) => `a${i}@example.com`,
		);
		expect(Value.Check(ToolsModel.batchCreateBody, { emails })).toBe(false);
	});

	test("rejects an oversized CSV string", () => {
		const file = "a@example.com\n".repeat(
			toolsConfig.constants.maxBatchCsvBytes / 10,
		);
		expect(Value.Check(ToolsModel.batchCreateBody, { file })).toBe(false);
	});

	test("issues 128-bit job tokens", async () => {
		const result = await createBatchHealthCheckController(
			{ body: { emails: ["a@example.com"] }, clientIp: "198.18.2.3" },
			{
				lookupMx: async () => ({
					status: "ok" as const,
					records: ["mx.example"],
				}),
			},
		);
		expect(result.token).toMatch(/^[a-f0-9]{32}$/);
	});
});

describe("global fan-out budget and cache", () => {
	test("a cached result is served without running or charging again", async () => {
		let runs = 0;
		const call = () =>
			cachedFanout({
				tool: "t",
				input: "Example.com ",
				ttlSeconds: 60,
				dnsCost: 100,
				run: async () => {
					runs++;
					return { ok: true };
				},
			});
		await call();
		await Bun.sleep(1);
		await call();
		expect(runs).toBe(1);
	});

	test("concurrent identical requests share one run", async () => {
		let runs = 0;
		const call = () =>
			cachedFanout({
				tool: "t2",
				input: "same.example",
				ttlSeconds: 60,
				dnsCost: 1,
				run: async () => {
					runs++;
					await Bun.sleep(10);
					return 1;
				},
			});
		await Promise.all([call(), call(), call()]);
		expect(runs).toBe(1);
	});

	test("refuses with 503 once the global per-minute DNS budget is spent", async () => {
		const limit = toolsConfig.TOOLS_DNS_QUERIES_PER_MINUTE;
		await chargeGlobalBudget("dns", limit, limit, 60);
		const error = await cachedFanout({
			tool: "t3",
			input: "fresh.example",
			ttlSeconds: 60,
			dnsCost: 1,
			run: async () => 1,
		}).catch((e: unknown) => e);
		expect(statusOf(error)).toBe(503);
	});

	test("the Gemini-style budget fails closed when Redis is down", async () => {
		memory.down = true;
		const error = await chargeGlobalBudget("gemini-rewrite", 1, 10, 86400, {
			failClosed: true,
		}).catch((e: unknown) => e);
		expect(statusOf(error)).toBe(503);
		// DNS budgets fail open instead, like the rate limiter.
		await expect(chargeGlobalBudget("dns", 1, 10, 60)).resolves.toBeUndefined();
	});

	test("the daily rewrite budget stops calls once spent", async () => {
		const { rewriteSpamCopyController } = await import(
			"../src/routes/tools/spam-check/spam-check.controllers"
		);
		const originalKey = toolsConfig.TOOLS_GEMINI_API_KEY;
		const originalLimit = toolsConfig.TOOLS_GEMINI_DAILY_LIMIT;
		const originalFetch = globalThis.fetch;
		let upstreamCalls = 0;
		toolsConfig.TOOLS_GEMINI_API_KEY = "test-key";
		toolsConfig.TOOLS_GEMINI_DAILY_LIMIT = 2;
		globalThis.fetch = (async () => {
			upstreamCalls++;
			return new Response(
				JSON.stringify({
					candidates: [
						{
							content: {
								parts: [{ text: '{"subject":"s","body":"b"}' }],
							},
						},
					],
				}),
			);
		}) as unknown as typeof fetch;
		try {
			await rewriteSpamCopyController("a", "b");
			await rewriteSpamCopyController("a", "b");
			const error = await rewriteSpamCopyController("a", "b").catch(
				(e: unknown) => e,
			);
			expect(statusOf(error)).toBe(503);
			expect(upstreamCalls).toBe(2);
		} finally {
			toolsConfig.TOOLS_GEMINI_API_KEY = originalKey;
			toolsConfig.TOOLS_GEMINI_DAILY_LIMIT = originalLimit;
			globalThis.fetch = originalFetch;
		}
	});

	test("upstream AI errors are not echoed to the caller", async () => {
		const { rewriteSpamCopyController } = await import(
			"../src/routes/tools/spam-check/spam-check.controllers"
		);
		const originalKey = toolsConfig.TOOLS_GEMINI_API_KEY;
		const originalFetch = globalThis.fetch;
		toolsConfig.TOOLS_GEMINI_API_KEY = "test-key";
		globalThis.fetch = (async () =>
			new Response(
				JSON.stringify({ error: { message: "API key AIza-secret quota" } }),
				{ status: 429 },
			)) as unknown as typeof fetch;
		try {
			const error = (await rewriteSpamCopyController("a", "b").catch(
				(e: unknown) => e,
			)) as { why?: string; message?: string };
			expect(JSON.stringify(error)).not.toContain("AIza");
		} finally {
			toolsConfig.TOOLS_GEMINI_API_KEY = originalKey;
			globalThis.fetch = originalFetch;
		}
	});
});

describe("POST /deliverability-test/inject", () => {
	const app = new Elysia().use(deliverabilityTestRoute);

	const inject = (
		rawMime: string,
		headers: Record<string, string> = {},
		ip = "198.18.3.3",
	) =>
		app.handle(
			new Request("http://localhost/deliverability-test/inject", {
				method: "POST",
				headers: {
					"content-type": "application/json",
					"x-forwarded-for": ip,
					...headers,
				},
				body: JSON.stringify({ rawMime }),
			}),
		);

	test("anonymous callers are limited per IP", async () => {
		const max = RATE_LIMIT_TIERS.inject.max;
		for (let i = 0; i < max; i++) {
			expect((await inject("To: x@y.example\n\nhi")).status).toBe(200);
		}
		expect((await inject("To: x@y.example\n\nhi")).status).toBe(429);
	});

	test("anonymous bodies over 1 MB are refused", async () => {
		const big = `To: x@y.example\n\n${"a".repeat(toolsConfig.constants.maxInjectBytes + 10)}`;
		expect((await inject(big)).status).toBe(413);
	});

	test("the inbox service, holding the internal secret, bypasses both", async () => {
		const original = toolsConfig.RELOOP_INTERNAL_SECRET;
		toolsConfig.RELOOP_INTERNAL_SECRET = "s3cret-for-tests";
		try {
			const big = `To: x@y.example\n\n${"a".repeat(toolsConfig.constants.maxInjectBytes + 10)}`;
			const response = await inject(big, {
				"x-internal-secret": "s3cret-for-tests",
			});
			expect(response.status).toBe(200);
			// A wrong secret is just an anonymous caller.
			expect(
				(await inject(big, { "x-internal-secret": "s3cret-for-test" })).status,
			).toBe(413);
		} finally {
			toolsConfig.RELOOP_INTERNAL_SECRET = original;
		}
	});

	test("the publicly documented default secret grants nothing in production", async () => {
		const { isInternalCaller } = await import(
			"../src/routes/tools/deliverability-test/deliverability-test.route"
		);
		const original = toolsConfig.RELOOP_INTERNAL_SECRET;
		const env = toolsConfig.NODE_ENV;
		toolsConfig.RELOOP_INTERNAL_SECRET = "reloop_internal_secret_default_123";
		toolsConfig.NODE_ENV = "production";
		try {
			expect(
				isInternalCaller(
					new Headers({
						"x-internal-secret": "reloop_internal_secret_default_123",
					}),
				),
			).toBe(false);
		} finally {
			toolsConfig.RELOOP_INTERNAL_SECRET = original;
			toolsConfig.NODE_ENV = env;
		}
	});
});
