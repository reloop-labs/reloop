/**
 * /check-recipient must not be an open mailbox-enumeration oracle: anonymous
 * callers get a per-IP budget of unknown-address lookups, a wrong internal
 * secret is refused, and the internal secret is never limited.
 */
import { describe, expect, test } from "bun:test";
import { apiErrorsPlugin } from "@reloop/auth/middleware";
import type { MissCounterStore } from "@reloop/domain/routes/kumomta/check-recipient/check-recipient.guard";
import { createCheckRecipientRoute } from "@reloop/domain/routes/kumomta/check-recipient/check-recipient.route";
import { Elysia } from "elysia";

const SECRET = "test-internal-secret-0123456789";

class MemoryCounter implements MissCounterStore {
	readonly counts = new Map<string, number>();
	async get<T>(key: string): Promise<T | undefined> {
		return this.counts.get(key) as T | undefined;
	}
	async incrementWithTtl(key: string): Promise<number> {
		const next = (this.counts.get(key) ?? 0) + 1;
		this.counts.set(key, next);
		return next;
	}
}

function setup(requireSecret = false) {
	const store = new MemoryCounter();
	const app = new Elysia().use(apiErrorsPlugin()).use(
		createCheckRecipientRoute({
			guard: {
				store,
				requireSecret,
				maxMisses: 3,
				windowSeconds: 60,
				internalSecret: SECRET,
			},
			// Only hello@example.com exists.
			checkRecipient: async (email) => ({
				allowed: email === "hello@example.com",
			}),
		}),
	);
	const call = (email: string, headers: Record<string, string> = {}) =>
		app.handle(
			new Request("http://localhost/check-recipient", {
				method: "POST",
				headers: {
					"content-type": "application/json",
					"x-forwarded-for": "203.0.113.7",
					...headers,
				},
				body: JSON.stringify({ email }),
			}),
		);
	return { call, store };
}

describe("POST /check-recipient guard", () => {
	test("anonymous callers are stopped after too many unknown addresses", async () => {
		const { call } = setup();
		for (const name of ["a", "b", "c"]) {
			expect((await call(`${name}@example.com`)).status).toBe(200);
		}
		// Budget spent: even a real mailbox is not confirmed to this caller.
		expect((await call("hello@example.com")).status).toBe(429);
		// Another IP has its own budget.
		const other = await call("hello@example.com", {
			"x-forwarded-for": "198.51.100.1",
		});
		expect(other.status).toBe(200);
	});

	test("lookups of real mailboxes do not use up the budget", async () => {
		const { call } = setup();
		for (let i = 0; i < 10; i++) {
			const res = await call("hello@example.com");
			expect(res.status).toBe(200);
			expect(await res.json()).toEqual({ allowed: true });
		}
	});

	test("the internal secret is never limited", async () => {
		const { call, store } = setup();
		for (let i = 0; i < 10; i++) {
			const res = await call(`nobody${i}@example.com`, {
				"x-internal-secret": SECRET,
			});
			expect(res.status).toBe(200);
		}
		expect(store.counts.size).toBe(0);
	});

	test("a wrong internal secret is refused", async () => {
		const { call } = setup();
		const res = await call("hello@example.com", {
			"x-internal-secret": "guess",
		});
		expect(res.status).toBe(401);
	});

	test("requireSecret refuses anonymous callers", async () => {
		const { call } = setup(true);
		expect((await call("hello@example.com")).status).toBe(401);
		const ok = await call("hello@example.com", { "x-internal-secret": SECRET });
		expect(ok.status).toBe(200);
	});
});
