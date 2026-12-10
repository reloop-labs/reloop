import { beforeEach, describe, expect, mock, test } from "bun:test";

const counts = new Map<string, number>();
let ttlSeconds = 60;

mock.module("@be/contacts/utils/loader", () => ({
	redis: {
		increment: async (key: string) => {
			const next = (counts.get(key) ?? 0) + 1;
			counts.set(key, next);
			return next;
		},
		expire: async () => true,
		ttl: async () => ttlSeconds,
	},
}));

const { Elysia } = await import("elysia");
const { rateLimitPlugin } = await import("@be/contacts/middleware/rate-limit");

const app = new Elysia()
	.use(rateLimitPlugin({ max: 1, windowSeconds: 60, namespace: "test" }))
	.get("/probe", () => ({ ok: true }), { rateLimit: true });

function probe(headers: Record<string, string>): Promise<Response> {
	return app.handle(new Request("http://localhost/probe", { headers }));
}

beforeEach(() => {
	counts.clear();
	ttlSeconds = 60;
});

describe("contacts rate limit identity", () => {
	test("keys on the proxy's X-Forwarded-For entry", async () => {
		await probe({ "x-forwarded-for": "6.6.6.6, 203.0.113.7" });
		expect([...counts.keys()]).toEqual(["rate-limit:mgmt:test:203.0.113.7"]);
	});

	test("forged cf-connecting-ip and x-real-ip do not open a fresh bucket", async () => {
		const real = { "x-forwarded-for": "203.0.113.8" };
		expect((await probe(real)).status).toBe(200);
		for (const forged of ["1.1.1.1", "2.2.2.2"]) {
			const response = await probe({
				...real,
				"cf-connecting-ip": forged,
				"x-real-ip": forged,
				"x-forwarded-for": `${forged}, 203.0.113.8`,
			});
			expect(response.status).toBe(429);
		}
	});

	test("a counter whose EXPIRE was lost is re-armed, not limited forever", async () => {
		counts.set("rate-limit:mgmt:test:203.0.113.9", 999);
		ttlSeconds = -1;
		const response = await probe({ "x-forwarded-for": "203.0.113.9" });
		expect(response.status).toBe(200);
	});
});
