import { describe, expect, test } from "bun:test";
import { apiKeyCredentialCacheKey } from "@reloop/auth/apikey/credential-cache";
import { hashApiKey } from "@reloop/auth/apikey/helpers";
import {
	type ApiRateLimitOptions,
	type ApiRateLimitRedis,
	apiErrorsPlugin,
	apiRateLimitPlugin,
	createAuthPlugin,
} from "@reloop/auth/middleware";
import { Elysia } from "elysia";
import { createError } from "evlog";
import { MemoryRedis } from "./memory-redis";

function memoryRedis(): ApiRateLimitRedis & {
	keys: () => string[];
	get: (key: string) => number | undefined;
} {
	const counts = new Map<string, number>();
	return {
		increment: async (key) => {
			const next = (counts.get(key) ?? 0) + 1;
			counts.set(key, next);
			return next;
		},
		expire: async () => 1,
		ttl: async () => 42,
		count: async (key) => counts.get(key) ?? 0,
		keys: () => [...counts.keys()],
		get: (key) => counts.get(key),
	};
}

function app(
	redis: ApiRateLimitRedis,
	max = 2,
	extra: Partial<ApiRateLimitOptions> = {},
) {
	return new Elysia({ prefix: "/api/test" })
		.use(
			apiRateLimitPlugin({
				redis,
				max,
				windowSeconds: 60,
				internalSecret: "s3cret",
				...extra,
			}),
		)
		.get("/private", ({ status }) => status(401, { message: "Auth" }))
		.get("/ok", () => "ok")
		.get("/health", () => "ok")
		.delete("/v1/files/health", () => "deleted");
}

const req = (
	path: string,
	headers: Record<string, string> = {},
	method = "GET",
) =>
	new Request(`http://localhost/api/test${path}`, {
		method,
		headers: { "x-forwarded-for": "1.2.3.4", ...headers },
	});

/** onAfterResponse runs after the response is returned. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

describe("apiRateLimitPlugin", () => {
	test("adds headers to 401 and 404 responses", async () => {
		const service = app(memoryRedis(), 10);
		for (const path of ["/private", "/missing"]) {
			const res = await service.handle(req(path));
			expect(res.headers.get("ratelimit-limit")).toBe("10");
			expect(res.headers.get("ratelimit-reset")).toBe("42");
			expect(res.headers.get("ratelimit-remaining")).not.toBeNull();
		}
	});

	test("returns 429 with retry-after once the budget is spent", async () => {
		const service = app(memoryRedis(), 2);
		await service.handle(req("/private"));
		await service.handle(req("/private"));
		const res = await service.handle(req("/private"));
		expect(res.status).toBe(429);
		expect(res.headers.get("retry-after")).toBe("42");
		expect(res.headers.get("ratelimit-remaining")).toBe("0");
		const body = (await res.json()) as Record<string, string>;
		expect(body.message).toBe("Too many requests");
		expect(body.fix).toContain("42");
	});

	test("buckets by API key before IP, without storing the key", async () => {
		const redis = memoryRedis();
		const service = app(redis, 1);
		await service.handle(req("/private", { "x-api-key": "rl_abc" }));
		const res = await service.handle(req("/private"));
		expect(res.status).toBe(401);
		expect(redis.keys().some((k) => k.includes("rl_abc"))).toBe(false);
		expect(redis.keys().some((k) => k.startsWith("rl:api:key:"))).toBe(true);
	});

	test("skips health probes and trusted internal calls", async () => {
		const redis = memoryRedis();
		const service = app(redis, 1);
		const health = await service.handle(req("/health"));
		const internal = await service.handle(
			req("/private", { "x-internal-secret": "s3cret" }),
		);
		expect(health.headers.get("ratelimit-limit")).toBeNull();
		expect(internal.headers.get("ratelimit-limit")).toBeNull();
		expect(redis.keys()).toHaveLength(0);
	});

	test("exempts only GET on the exact health path", async () => {
		const service = app(memoryRedis(), 10);
		for (const [path, method] of [
			["/health", "DELETE"],
			["/v1/files/health", "DELETE"],
		] as const) {
			const res = await service.handle(req(path, {}, method));
			expect(res.headers.get("ratelimit-limit")).toBe("10");
		}
	});

	test("fails open when Redis errors", async () => {
		const broken: ApiRateLimitRedis = {
			increment: () => Promise.reject(new Error("down")),
			expire: async () => 1,
			ttl: async () => 1,
			count: () => Promise.reject(new Error("down")),
		};
		const res = await app(broken).handle(req("/private"));
		expect(res.status).toBe(401);
		expect(res.headers.get("ratelimit-limit")).toBeNull();
	});

	test("fails open when Redis hangs", async () => {
		const hung: ApiRateLimitRedis = {
			increment: () => new Promise(() => {}),
			expire: async () => 1,
			ttl: async () => 1,
			count: () => new Promise(() => {}),
		};
		const started = Date.now();
		const res = await app(hung).handle(req("/private"));
		expect(res.status).toBe(401);
		expect(Date.now() - started).toBeLessThan(1500);
	});
});

describe("client IP", () => {
	test("ignores spoofed cf-connecting-ip and left XFF entries", async () => {
		const redis = memoryRedis();
		const service = app(redis, 100);
		for (const fake of ["6.6.6.1", "6.6.6.2"]) {
			await service.handle(
				req("/ok", {
					"cf-connecting-ip": fake,
					"x-real-ip": fake,
					"x-forwarded-for": `${fake}, 203.0.113.7`,
				}),
			);
		}
		expect(redis.get("rl:api:ip:203.0.113.7")).toBe(2);
		expect(redis.keys().some((k) => k.includes("6.6.6."))).toBe(false);
	});

	test("honours cf-connecting-ip when Cloudflare is trusted", async () => {
		const redis = memoryRedis();
		const service = app(redis, 100, {
			clientIpPolicy: { trustedProxyHops: 1, trustCloudflare: true },
		});
		await service.handle(req("/ok", { "cf-connecting-ip": "198.51.100.4" }));
		expect(redis.get("rl:api:ip:198.51.100.4")).toBe(1);
	});
});

describe("invented credentials", () => {
	test("every request counts against the IP ceiling", async () => {
		const redis = memoryRedis();
		const service = app(redis, 600, { ipMax: 3 });
		const statuses: number[] = [];
		for (let n = 0; n < 4; n++) {
			const res = await service.handle(
				req("/ok", { "x-api-key": `rl_invented_${n}` }),
			);
			statuses.push(res.status);
			// The IP bucket (3) is stricter than each key's (600).
			expect(res.headers.get("ratelimit-limit")).toBe("3");
			if (res.status === 429) {
				const body = (await res.json()) as Record<string, string>;
				expect(body.why).toBe(
					"This IP address exceeded 3 API requests per 60s.",
				);
				expect(res.headers.get("retry-after")).toBe("42");
			}
		}
		expect(statuses).toEqual([200, 200, 200, 429]);
		expect(redis.get("rl:api:ipall:1.2.3.4")).toBe(4);
	});

	test("a real key near its own limit shows its own headers", async () => {
		const service = app(memoryRedis(), 2, { ipMax: 3000 });
		const res = await service.handle(req("/ok", { "x-api-key": "rl_real" }));
		expect(res.headers.get("ratelimit-limit")).toBe("2");
		expect(res.headers.get("ratelimit-remaining")).toBe("1");
	});

	test("anonymous requests keep their own 600 bucket", async () => {
		const redis = memoryRedis();
		const service = app(redis, 600);
		await service.handle(req("/ok", { "x-api-key": "rl_one" }));
		await service.handle(req("/ok"));
		expect(redis.get("rl:api:ip:1.2.3.4")).toBe(1);
		expect(redis.get("rl:api:ipall:1.2.3.4")).toBe(2);
	});
});

describe("failed-auth throttle", () => {
	const blockedBody = (body: Record<string, string>) => {
		expect(body.message).toBe("Too many failed authentication attempts");
		expect(body.code).toBe("rate_limited");
		expect(body.why).toBe(
			"This client sent more than 2 requests with invalid credentials in 60s.",
		);
		expect(body.fix).toBe(
			"Check your API key or sign in again, then retry in 42 second(s).",
		);
		expect(body.link).toBe("https://reloop.sh/docs/api/usage-limits");
	};

	async function expectBlocked(service: {
		handle: (r: Request) => Promise<Response>;
	}) {
		const res = await service.handle(req("/ok"));
		expect(res.status).toBe(429);
		expect(res.headers.get("retry-after")).toBe("42");
		expect(res.headers.get("ratelimit-limit")).toBe("2");
		expect(res.headers.get("ratelimit-remaining")).toBe("0");
		blockedBody((await res.json()) as Record<string, string>);
	}

	test("counts early macro returns and blocks before the credential lookup", async () => {
		const redis = memoryRedis();
		let lookups = 0;
		class CountingRedis extends MemoryRedis {
			override async get<T>(key: string): Promise<T | undefined> {
				lookups += 1;
				return super.get<T>(key);
			}
		}
		// The key is rejected from the credential cache (an expired entry, which
		// the lookup then evicts), so the test needs no Postgres: CI runs these
		// tests without a database. Re-seeded before every attempt.
		const authRedis = new CountingRedis();
		const seedExpiredKey = () =>
			authRedis.set(
				apiKeyCredentialCacheKey(hashApiKey("rl_invented_key_for_test")),
				{ userId: "u", organizationId: "o", apiKeyId: "k", expiresAtMs: 1 },
			);
		const service = new Elysia({ prefix: "/api/test" })
			.use(apiErrorsPlugin())
			.use(
				apiRateLimitPlugin({
					redis,
					max: 100,
					authFailMax: 2,
					internalSecret: "s3cret",
				}),
			)
			.use(
				createAuthPlugin({
					baseUrl: "http://127.0.0.1:1",
					redis: authRedis,
				}),
			)
			.get("/ok", () => "ok")
			.get("/auth", () => "secret", { auth: true });
		const invented = { "x-api-key": "rl_invented_key_for_test" };
		for (let n = 0; n < 2; n++) {
			await seedExpiredKey();
			expect((await service.handle(req("/auth", invented))).status).toBe(401);
			await settle();
		}
		expect(lookups).toBeGreaterThan(0);
		expect(redis.get("rl:api:authfail:ip:1.2.3.4")).toBe(2);
		await expectBlocked(service);
		const before = lookups;
		const blocked = await service.handle(req("/auth", invented));
		expect(blocked.status).toBe(429);
		expect(lookups).toBe(before);
		// Other IPs are unaffected.
		const other = await service.handle(
			req("/ok", { "x-forwarded-for": "203.0.113.7" }),
		);
		expect(other.status).toBe(200);
	});

	test("counts thrown 401s", async () => {
		const redis = memoryRedis();
		const service = new Elysia({ prefix: "/api/test" })
			.use(apiErrorsPlugin())
			.use(apiRateLimitPlugin({ redis, max: 100, authFailMax: 2 }))
			.get("/ok", () => "ok")
			.get("/throw", () => {
				throw createError({ status: 401, message: "Invalid token" });
			});
		for (let n = 0; n < 2; n++) {
			expect((await service.handle(req("/throw"))).status).toBe(401);
			await settle();
		}
		await expectBlocked(service);
	});

	test("counts returned 401s and raw Responses, not other errors", async () => {
		const redis = memoryRedis();
		const service = new Elysia({ prefix: "/api/test" })
			.use(apiRateLimitPlugin({ redis, max: 100, authFailMax: 2 }))
			.get("/ok", () => "ok")
			.get("/ret", ({ status }) => status(401, { message: "no" }))
			.get("/raw", () => new Response("no", { status: 401 }))
			.get("/forbidden", ({ status }) => status(403, { message: "no" }));
		await service.handle(req("/forbidden"));
		await service.handle(req("/missing"));
		await settle();
		expect(redis.get("rl:api:authfail:ip:1.2.3.4")).toBeUndefined();
		await service.handle(req("/ret"));
		await service.handle(req("/raw"));
		await settle();
		await expectBlocked(service);
	});

	test("shares the Rust key and skips internal callers", async () => {
		const redis = memoryRedis();
		// As if a Rust service had already counted the failures.
		await redis.increment("rl:api:authfail:ip:1.2.3.4");
		await redis.increment("rl:api:authfail:ip:1.2.3.4");
		const service = app(redis, 100, { authFailMax: 2 });
		await expectBlocked(service);
		const internal = await service.handle(
			req("/ok", { "x-internal-secret": "s3cret" }),
		);
		expect(internal.status).toBe(200);
	});

	test("fails open when the counter cannot be read", async () => {
		const redis = memoryRedis();
		const service = app(
			{ ...redis, count: () => Promise.reject(new Error("down")) },
			100,
			{ authFailMax: 1 },
		);
		await service.handle(req("/private"));
		await settle();
		expect((await service.handle(req("/ok"))).status).toBe(200);
	});
});

describe("per-IP exempt paths (relayed logins)", () => {
	test("wrong passwords relayed from one IP never lock out other customers", async () => {
		const redis = memoryRedis();
		const service = new Elysia({ prefix: "/api/domain" })
			.use(apiErrorsPlugin())
			.use(
				apiRateLimitPlugin({
					redis,
					max: 100,
					ipMax: 5,
					authFailMax: 2,
					perIpExemptPaths: ["/api/domain/v1/smtp-auth"],
				}),
			)
			.post("/v1/smtp-auth", ({ request, status }) =>
				request.headers.get("x-api-key") === "rl_prod_good_key_000000000000"
					? "ok"
					: status(401, { message: "Unauthorized" }),
			)
			.get("/v1/other", ({ status }) =>
				status(401, { message: "Unauthorized" }),
			);
		const relay = (key: string) =>
			new Request("http://localhost/api/domain/v1/smtp-auth", {
				method: "POST",
				headers: {
					"x-api-key": key,
					"user-agent": "ReloopSmtp/1.0",
					"x-forwarded-for": "10.0.0.9",
				},
			});
		// Far more wrong passwords than authFailMax and ipMax, all from KumoMTA's IP.
		for (let n = 0; n < 40; n++) {
			expect(
				(await service.handle(relay(`rl_prod_wrong_${n}_000000000000`))).status,
			).toBe(401);
			await settle();
		}
		expect(
			(await service.handle(relay("rl_prod_good_key_000000000000"))).status,
		).toBe(200);
		expect(redis.get("rl:api:authfail:ip:10.0.0.9")).toBeUndefined();

		// Other paths from the same IP are still throttled.
		const other = () =>
			new Request("http://localhost/api/domain/v1/other", {
				headers: { "user-agent": "t", "x-forwarded-for": "10.0.0.9" },
			});
		for (let n = 0; n < 2; n++) {
			expect((await service.handle(other())).status).toBe(401);
			await settle();
		}
		expect((await service.handle(other())).status).toBe(429);
	});
});
